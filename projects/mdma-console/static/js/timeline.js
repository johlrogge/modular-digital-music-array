// The preview timeline: the workbench's preview deck shows the track being previewed as a progress bar with the
// track's cues and phrase lines (never beats or bars: those belong to a zoomed-in view), and beat
// steps (ADR-031). The node holds every rule: it says where the bars, phrases and cues are
// (GET /api/tracks/:hash/timeline), where a click lands (the nearest beat, or exactly where asked
// while Alt is held) and where a beat step goes. The browser draws what it is given and says which.
// Progress runs on player.js's local clock.
//
// Step size n (1, 4, 8, 16 or 32 beats, default 8) is a per-device preference, kept in localStorage
// like the theme. While previewing and no text field has the focus: Left / Right step n beats,
// Shift+Left / Shift+Right go to the previous / next bar start and PageUp / PageDown to the previous /
// next phrase start (both logic.js markTarget; Up / Down are row navigation), , and . cycle n, 1..8 jump to hot cue n (hot cues count from the pad: pad 1 is index 0).
import { api, cachedPromise, call, enc, h, loadCatalogue, on, plural, store } from "./core.js";
import { $, $$, typing } from "./dom.js";
import { toast } from "./toast.js";
import { clockText, fmtMs } from "./format.js";
import { noModifiers } from "./keys.js";
import { NO_GRID, hotCueMs, isPreviewOf, markTarget, stepKeyDir } from "./logic.js";
import { onProgress, position, seekAt, seekBeats, seekTo } from "./player.js";
import { leftAt, phrasesOf, profilePicker, waveformRow } from "./overview.js";
import { overview } from "./overviewStrip.js";
import { browserStorage, pref } from "./storage.js";
import { forgetSpectra, forgetSpectrum, loadSpectrum, profilesOnce, requestWaveform } from "./waveform.js";
import { fracOf, nextRecheck, outcomeOf, spanMs } from "./waveformDraw.js";

const STEPS = [1, 4, 8, 16, 32];
const DEFAULT_STEP = 8;
const stepPref = pref(browserStorage, "mdma-beat-step", STEPS.map(String), String(DEFAULT_STEP));

let step = DEFAULT_STEP; // read from localStorage by init()

function setStep(n) {
  step = n;
  stepPref.write(String(n)); // without storage the choice lasts until the page reloads
  $$(".tl").forEach(paintSteps);
}

/** Cycle n one size down (-1) or up (+1), wrapping round. */
const cycle = (dir) => setStep(STEPS[(STEPS.indexOf(step) + dir + STEPS.length) % STEPS.length]);

/** Label the n buttons and the beat buttons of a timeline from the step size and whether the track has a grid. */
function paintSteps(el) {
  for (const b of $$("[data-n]", el)) b.setAttribute("aria-pressed", String(Number(b.dataset.n) === step));
  for (const b of $$("[data-beats]", el)) {
    const back = Number(b.dataset.beats) < 0;
    b.textContent = (back ? "−" : "+") + step;
    b.disabled = !el._data.grid;
    b.title = el._data.grid ? (back ? "Back " : "Forward ") + plural(step, "beat") + (back ? " (←" : " (→") + " · Shift+" + (back ? "←" : "→") + " for a bar · " + (back ? "PageUp" : "PageDown") + " for a phrase)" : NO_GRID;
  }
}

// One request per track while it is previewed; a failed one is asked again next time.
const timelines = new Map(); // hash -> Promise of the body

const timelineOf = (hash) => cachedPromise(timelines, hash, () => api("/api/tracks/" + enc(hash) + "/timeline"));

// The overview waveform (ADR-054, ADR-067 section 10). Spectrum, tiles and rendered surfaces are cached in
// waveform.js (a few spectra at most, the ones on screen always), so the redraw every player event causes only
// copies a surface.
// Without a spectrum the bar stays plain, with a hint and a "Compute waveform" action; after "queued" the
// spectrum is asked for again a few times with growing delays (RECHECK_MS), then "Not available yet".
const computes = new Map(); // hash -> state of Compute waveform: queued, unavailable, complete, hidden (see computeNote)

/** What a timeline knows of the track's spectrum: { meta, url, profiles }, { meta: null } (none) or { error }. Never rejects. */
async function spectrumOf(t) {
  if (!t.spectrum_url) return { meta: null };
  try {
    const meta = await loadSpectrum(t.spectrum_url);
    return meta ? { meta, url: t.spectrum_url, profiles: await profilesOnce() } : { meta: null };
  } catch (e) {
    return { error: e };
  }
}

const previewing = (hash) => isPreviewOf(hash, store.player);

/** Draw again every timeline of `hash` with `spec` (default: what it has), e.g. after a state change. */
function repaint(hash, spec) {
  for (const el of $$(".tl")) if (el._hash === hash && el._data) draw(el, el._data, hash, spec || el._spec);
}

/**
 * Ask the node again for the spectrum of `hash`; true when that settled it (found, or an error to show). A track that
 * had no spectrum_url may have got one: the catalogue is read again for it (the store is stale).
 */
async function refresh(hash) {
  let t = store.tracks.get(hash);
  if (t && !t.spectrum_url) {
    await loadCatalogue();
    t = store.tracks.get(hash);
  }
  if (!t || !t.spectrum_url) return false;
  forgetSpectrum(t.spectrum_url);
  const spec = await spectrumOf(t);
  if (spec.meta || spec.error) repaint(hash, spec);
  return !!(spec.meta || spec.error);
}

function recheck(hash, attempt = 0) {
  const delay = nextRecheck(attempt);
  if (delay === "unavailable") {
    computes.set(hash, "unavailable");
    return repaint(hash);
  }
  setTimeout(async () => {
    if (!previewing(hash) || computes.get(hash) !== "queued") return; // the preview ended: stop
    if (!(await refresh(hash))) recheck(hash, attempt + 1);
  }, delay);
}

async function compute(hash) {
  // A refusal that says the node is too old is a state (outcomeOf), not an error to toast.
  const { ok, value: state } = await call("compute the waveform", () => requestWaveform(hash).then(outcomeOf, (e) => outcomeOf(null, e) ?? Promise.reject(e)));
  if (ok && !state) toast("The node's answer to computing the waveform was not understood");
  if (!state) return repaint(hash);
  computes.set(hash, state);
  if (state === "queued") recheck(hash);
  if (state === "complete" && (await refresh(hash))) return;
  repaint(hash);
}

// Every seek names the track the timeline is of (`hash`): one sent as the preview ends is refused
// by the node instead of moving the track that comes back.
const beats = (hash, dir) => seekBeats(dir * step, hash);
const jump = (hash, cue) => seekMs(hash, cue.at_ms);
const seekMs = (hash, ms) => seekTo(ms, { placement: "free", hash });

// A redraw of the timeline (another preview, a state change, the editor closing) drops the keyboard
// focus with the old control. The control that had it (by its data attribute) is remembered here and
// focused again in the new timeline.
let focused = null;

/** A selector that finds in another timeline the control `b` is, or null for anything else. */
function controlKey(b) {
  if (!b || !b.closest(".tl")) return null;
  for (const k of ["beats", "n", "pin", "profile"]) if (b.dataset[k] !== undefined) return "[data-" + k + '="' + b.dataset[k] + '"]';
  return null;
}

/** Draw the timeline of `data` (of the track `hash`) into `el`, and keep its playhead on the local clock while `el` is on the page. */
function draw(el, data, hash, spec) {
  if (el._stop) el._stop(); // drawn again (a state change): the old drawing's clock and observer go
  const stop = () => {
    stopProgress();
    ov.stop();
  };
  el._stop = stop;
  el._data = data;
  el._hash = hash;
  el._spec = spec;
  el.removeAttribute("aria-busy");
  const meta = spec.meta || null;
  const total = () => position().dur || data.duration_ms;
  // ONE duration for the waveform, the phrase lines, the pins and seeking.
  const span = () => spanMs(meta, total());
  const time = h("span", { class: "tl-time num" });
  // A tile that fails to load: draw again with the error instead of an empty strip.
  const ov = overview({
    phrases_ms: phrasesOf(data),
    cues: data.cues.filter((c) => c.kind !== "hot"), // the hot cues are the pins
    span,
    spec,
    title: "Click to seek · snaps to the beat when there is one · hold Alt to place freely",
    onPick: (frac, e) => seekAt(frac, e.altKey, hash, span()),
    onFail: (e) => draw(el, data, hash, { error: e }),
  });
  const bar = ov.el;
  const pins = h(
    "div",
    { class: "tl-pins" },
    data.cues
      .filter((c) => c.kind === "hot")
      .map((c, i) => {
        const name = c.label || (c.index != null ? String(c.index + 1) : "•");
        return h("button", { class: "tl-pin", "data-pin": i, style: leftAt(c.at_ms, span()), title: "Jump to " + name + " · " + fmtMs(c.at_ms), onclick: () => jump(hash, c) }, [name]);
      }),
  );
  const nSeg = h("div", { class: "seg", role: "group", "aria-label": "Beats per step" }, STEPS.map((n) => h("button", { "data-n": n, onclick: () => setStep(n) }, [n])));
  const stepBtn = (dir) => h("button", { class: "btn", "data-beats": dir, onclick: () => beats(hash, dir) });
  // Under the bar: the profile picker, or what is the matter with the waveform.
  const picker = profilePicker(spec, ov.profile(), (profile) => ov.setProfile(profile));
  const aside = waveformRow(spec, { state: computes.get(hash), picker, onCompute: () => compute(hash) });
  el.replaceChildren(pins, bar, ...aside, h("div", { class: "tl-ctl" }, [stepBtn(-1), nSeg, stepBtn(1), time]));
  paintSteps(el);
  const lost = !document.activeElement || document.activeElement === document.body;
  if (focused && el.isConnected && lost) {
    const same = $(focused, el);
    if (same) same.focus();
  }

  ov.start();

  const paint = () => {
    if (!el.isConnected) return stop();
    const { pos } = position();
    const frac = fracOf(pos, span());
    ov.paint({ head: frac, played: frac });
    time.textContent = clockText(pos, total());
  };
  const stopProgress = onProgress(paint);
  paint();
}

/**
 * Fetch the timeline of track `t` and its spectrum (see spectrumOf) and give both to `draw(data, spec)`;
 * when the timeline cannot be fetched, `el` says so instead and is marked `data-failed`. The one load path of every view of a track.
 */
export function withTimeline(t, el, draw) {
  Promise.all([timelineOf(t.hash), spectrumOf(t)]).then(
    ([data, spec]) => draw(data, spec),
    () => {
      el.setAttribute("data-failed", "");
      el.replaceChildren(h("span", { class: "kicker", text: "Timeline unavailable" }));
    },
  );
}

/**
 * Done with the fetched timeline of `hash` (the editor closed). The track being previewed keeps it, and its
 * timeline is drawn again: the editor's edits are in that same object. Any other track's goes.
 */
export function releaseTimeline(hash) {
  if (previewing(hash)) repaint(hash);
  else timelines.delete(hash);
}

/**
 * Draw the timeline of track `t` (the one being previewed) in `el`, in place of what `el` held, unless `el` holds
 * it already, drawn or on its way. Drawn anew: another track, a spectrum_url the drawn one lacked (the catalogue
 * was read again: a placeholder track before it loaded, a spectrum computed since), or a fetch that failed.
 */
export function timeline(el, t) {
  const url = t.spectrum_url || null;
  const old = $(".tl", el);
  if (old && old._of === t.hash && old._url === url && !old.hasAttribute("data-failed")) return;
  stopTimeline(el);
  const tl = h("div", { class: "tl", "aria-busy": "true" });
  tl._of = t.hash;
  tl._url = url;
  el.replaceChildren(tl);
  withTimeline(t, tl, (data, spec) => draw(tl, data, t.hash, spec));
}

/** Stop the timeline drawn in `el`, if one is: its clock and its strip let go at once (the deck hides or leaves). */
export function stopTimeline(el) {
  const tl = $(".tl", el);
  if (tl && tl._stop) tl._stop();
}

/**
 * Read the step size, forget the timelines when a preview ends, remember the focused control
 * across redraws and wire the preview keys. app.js calls it.
 */
export function init() {
  step = Number(stepPref.read());
  let previewed = null; // the hash previewed at the last player event
  on("player", () => {
    const now = store.player.preview ? store.player.now : null;
    if (now !== previewed) {
      // The preview ended or moved to another track: what was fetched for the old one goes.
      previewed = now;
      timelines.clear(); // cues may have changed by the next preview
      forgetSpectra(); // a spectrum may have been computed by then: ask the node again so it shows up
      computes.clear();
    }
    if (!store.player.preview) focused = null; // a preview started elsewhere (CLI, TUI) must not pull the focus
  });

  document.addEventListener("focusin", (e) => {
    focused = controlKey(e.target);
  });
  document.addEventListener("focusout", (e) => {
    // Focus that leaves for the page is let go; a control that was removed by a redraw is kept.
    setTimeout(() => {
      if (e.target.isConnected) focused = controlKey(document.activeElement);
    });
  });

  document.addEventListener("keydown", (e) => {
    if (!store.player.preview || !noModifiers(e)) return;
    if (typing()) return;
    const tl = $(".tl");
    if (!tl || !tl._data) return;
    const arrow = e.key === "ArrowLeft" || e.key === "ArrowRight";
    const page = e.key === "PageUp" || e.key === "PageDown";
    if (e.shiftKey && !arrow) return;
    if (arrow || page) {
      e.preventDefault();
      const dir = e.key === "ArrowLeft" || e.key === "PageUp" ? -1 : 1;
      if (!tl._data.grid) {
        if (!e.repeat) toast(NO_GRID);
      } else if (page || e.shiftKey) {
        const marks = page ? tl._data.grid.phrases_ms : tl._data.grid.bars_ms;
        const to = markTarget(marks, position().pos, dir);
        if (to !== null) seekMs(tl._hash, to);
      } else beats(tl._hash, dir);
    } else if (stepKeyDir(e.key) !== null) {
      e.preventDefault();
      if (!e.repeat) cycle(stepKeyDir(e.key));
    } else if (/^[1-8]$/.test(e.key)) {
      e.preventDefault();
      if (e.repeat) return;
      const at = hotCueMs(tl._data.cues, Number(e.key) - 1);
      if (at !== null) seekMs(tl._hash, at);
      else toast("No hot cue " + e.key);
    }
  });
}

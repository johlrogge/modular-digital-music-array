// The preview timeline: the workbench row being previewed expands into a progress bar with the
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
import { $, $$, actions, api, cachedPromise, enc, h, loadCatalogue, on, plural, store, toast, typing } from "./core.js";
import { failure } from "./errors.js";
import { fmt } from "./format.js";
import { markTarget, stepKeyDir } from "./logic.js";
import { onProgress, position, seekAt, transport } from "./player.js";
import { forgetSpectra, forgetSpectrum, loadSpectrum, prepareSurface, profilesOnce, requestWaveform } from "./waveform.js";
import { chosenProfile, computeNote, devicePx, fracOf, nextRecheck, outcomeOf, paintFrame, rememberProfile, spanMs } from "./waveformDraw.js";

const STEPS = [1, 4, 8, 16, 32];
const STEP_KEY = "mdma-beat-step";
const DEFAULT_STEP = 8;
const NO_GRID = "No beat grid for this track";

function readStep() {
  try {
    const n = Number(localStorage.getItem(STEP_KEY));
    return STEPS.includes(n) ? n : DEFAULT_STEP;
  } catch (e) {
    return DEFAULT_STEP;
  }
}

let step = DEFAULT_STEP; // read from localStorage by init()

function setStep(n) {
  step = n;
  try {
    localStorage.setItem(STEP_KEY, String(n));
  } catch (e) {
    /* storage is off: the choice lasts until the page reloads */
  }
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
// waveform.js until the previewed track changes, so the redraw every player event causes only copies a surface.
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

const previewing = (hash) => !!store.player.preview && store.player.now === hash;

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
  let state = null;
  try {
    state = outcomeOf(await requestWaveform(hash));
    if (!state) toast("The node's answer to computing the waveform was not understood");
  } catch (e) {
    state = outcomeOf(null, e);
    if (!state) toast(failure("compute the waveform", e));
  }
  if (!state) return repaint(hash);
  computes.set(hash, state);
  if (state === "queued") recheck(hash);
  if (state === "complete" && (await refresh(hash))) return;
  repaint(hash);
}

const makeSurface = (w, h) => Object.assign(document.createElement("canvas"), { width: w, height: h });

// Every seek names the track the timeline is of (`hash`): one sent as the preview ends is refused
// by the node instead of moving the track that comes back.
const beats = (hash, dir) => transport(() => actions.seek({ by_beats: dir * step, hash }));
const jump = (hash, cue) => seekMs(hash, cue.at_ms);
const seekMs = (hash, ms) => transport(() => actions.seek({ to_ms: ms, placement: "free", hash }));

// A player event redraws the rows and so the timeline, which drops the keyboard focus with the old
// control. The control that had it (by its data attribute) is remembered here and focused again in
// the new timeline.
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
  let ro = null; // the size observer, when there is a waveform
  const stop = () => {
    stopProgress();
    if (ro) ro.disconnect();
  };
  el._stop = stop;
  const gen = (el._gen = (el._gen || 0) + 1);
  el._data = data;
  el._hash = hash;
  el._spec = spec;
  el.removeAttribute("aria-busy");
  const meta = spec.meta || null;
  const total = () => position().dur || data.duration_ms;
  // ONE duration for the waveform, the phrase lines, the pins and seeking.
  const span = () => spanMs(meta, total());
  const at = (ms) => "left:" + fracOf(ms, span()) * 100 + "%";
  const fill = meta ? null : h("div", { class: "tl-fill" });
  const head = meta ? h("i", { class: "tl-head" }) : null;
  const canvas = meta ? h("canvas", { class: "tl-canvas" }) : null;
  const time = h("span", { class: "tl-time num" });
  const bar = h(
    "div",
    { class: meta ? "tl-bar wf" : "tl-bar", title: "Click to seek · snaps to the beat when there is one · hold Alt to place freely" },
    [
      canvas,
      fill,
      ...(data.grid ? data.grid.phrases_ms.map((ms) => h("i", { class: "tl-phrase", style: at(ms) })) : []),
      ...data.cues.filter((c) => c.kind !== "hot").map((c) => h("i", { class: "tl-tick", style: at(c.at_ms) })),
      head,
    ],
  );
  bar.addEventListener("click", (e) => {
    const r = bar.getBoundingClientRect();
    if (!span() || !r.width) return;
    seekAt(fracOf(e.clientX - r.left, r.width), e.altKey, hash, span());
  });
  const pins = h(
    "div",
    { class: "tl-pins" },
    data.cues
      .filter((c) => c.kind === "hot")
      .map((c, i) => {
        const name = c.label || (c.index != null ? String(c.index + 1) : "•");
        return h("button", { class: "tl-pin", "data-pin": i, style: at(c.at_ms), title: "Jump to " + name + " · " + fmt(c.at_ms / 1000), onclick: () => jump(hash, c) }, [name]);
      }),
  );
  const nSeg = h("div", { class: "seg", role: "group", "aria-label": "Beats per step" }, STEPS.map((n) => h("button", { "data-n": n, onclick: () => setStep(n) }, [n])));
  const stepBtn = (dir) => h("button", { class: "btn", "data-beats": dir, onclick: () => beats(hash, dir) });
  // Under the bar: the profile picker, or what is the matter with the waveform.
  let profile = meta ? chosenProfile(spec.profiles) : null;
  const picker = meta
    ? h(
        "select",
        {
          class: "tl-profile",
          "data-profile": "1",
          "aria-label": "Waveform profile",
          onchange: (e) => {
            profile = spec.profiles.profiles.find((p) => p.id === e.target.value) || profile;
            rememberProfile(profile.id);
            render();
          },
        },
        spec.profiles.profiles.map((p) => h("option", { value: p.id, selected: p.id === profile.id, text: p.name })),
      )
    : null;
  const { note, action } = computeNote(computes.get(hash));
  const asideKids = spec.error
    ? [h("span", { class: "kicker", role: "alert", text: "Waveform unavailable (" + (spec.error.status || "offline") + ")" })]
    : meta
      ? [picker]
      : [note ? h("span", { class: "kicker", role: "status", text: note }) : null, action ? h("button", { class: "btn ghost", onclick: (e) => ((e.currentTarget.disabled = true), compute(hash)) }, ["Compute waveform"]) : null];
  const aside = asideKids.some(Boolean) ? [h("div", { class: "tl-wf-row" }, asideKids)] : []; // replaceChildren would print a null
  el.replaceChildren(pins, bar, ...aside, h("div", { class: "tl-ctl" }, [stepBtn(-1), nSeg, stepBtn(1), time]));
  paintSteps(el);
  const lost = !document.activeElement || document.activeElement === document.body;
  if (focused && el.isConnected && lost) {
    const same = $(focused, el);
    if (same) same.focus();
  }

  // The waveform: render (cached, off screen) when the width or profile is new, copy it to the canvas on every paint.
  let shown = null; // { surface, w, h, id } on the canvas now
  let frac = 0;
  let renderSeq = 0; // the newest render wins: an older one finishing late must not overwrite it
  const frame = () => shown && paintFrame(canvas.getContext("2d"), shown.surface, shown.w, shown.h, frac);
  const render = async () => {
    const cssW = bar.clientWidth;
    if (!meta || !cssW) return;
    const dpr = window.devicePixelRatio || 1;
    const [w, hh] = [devicePx(cssW, dpr), devicePx(bar.clientHeight, dpr)];
    if (shown && shown.w === w && shown.h === hh && shown.id === profile.id) return;
    const ticket = ++renderSeq;
    const id = profile.id;
    let done;
    try {
      done = await prepareSurface(spec.url, profile, w, hh, makeSurface);
    } catch (e) {
      // A tile failed (not kept, so the next draw asks again): say so instead of an empty strip.
      if (el._gen === gen && el.isConnected) draw(el, data, hash, { error: e });
      return;
    }
    if (!done || ticket !== renderSeq || el._gen !== gen || !el.isConnected) return;
    canvas.width = w; // sizing clears the canvas
    canvas.height = hh;
    shown = { surface: done.surface, w, h: hh, id };
    frame();
  };
  if (meta && typeof ResizeObserver !== "undefined") {
    ro = new ResizeObserver(render);
    ro.observe(bar);
  }
  render();

  const paint = () => {
    if (!el.isConnected) return stop();
    const { pos } = position();
    frac = fracOf(pos, span());
    if (head) head.style.left = frac * 100 + "%";
    else fill.style.width = frac * 100 + "%";
    if (meta) frame();
    time.textContent = fmt(Math.floor(pos / 1000)) + (total() ? " / " + fmt(total() / 1000) : "");
  };
  const stopProgress = onProgress(paint);
  paint();
}

/** Put the timeline of track `t` (the one being previewed) under its row `li`. */
export function timeline(li, t) {
  const el = h("div", { class: "tl", "aria-busy": "true" });
  li.appendChild(el);
  Promise.all([timelineOf(t.hash), spectrumOf(t)]).then(
    ([data, spec]) => draw(el, data, t.hash, spec),
    () => el.replaceChildren(h("span", { class: "kicker", text: "Timeline unavailable" })),
  );
}

/**
 * Read the step size, forget the timelines when a preview ends, remember the focused control
 * across redraws and wire the preview keys. app.js calls it.
 */
export function init() {
  step = readStep();
  let previewed = null; // the hash previewed at the last player event
  on("player", () => {
    const now = store.player.preview ? store.player.now : null;
    if (now !== previewed) {
      // The preview ended or moved to another track: what was fetched for the old one goes.
      previewed = now;
      timelines.clear(); // cues may have changed by the next preview
      forgetSpectra(); // a spectrum may have been computed by then; no canvases pile up across tracks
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
    if (!store.player.preview || e.ctrlKey || e.metaKey || e.altKey) return;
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
      const cue = tl._data.cues.find((c) => c.kind === "hot" && c.index === Number(e.key) - 1);
      if (cue) jump(tl._hash, cue);
      else toast("No hot cue " + e.key);
    }
  });
}

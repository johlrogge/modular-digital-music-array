// The preview timeline: the workbench's preview deck shows the track being previewed as a progress bar with the
// track's cues and phrase lines (never beats or bars: those belong to a zoomed-in view), and beat steps (ADR-031).
// The node holds every rule: it says where the bars, phrases and cues are (GET /api/tracks/:hash/timeline), where a
// click lands (the nearest beat, or exactly where asked while Alt is held) and where a beat step goes. The browser
// draws what it is given and says which. Progress runs on player.js's local clock.
//
// Step size n (1, 4, 8, 16 or 32 beats, default 8) is a per-device preference, kept in localStorage like the theme.
// While previewing and no text field has the focus: Left / Right step n beats, Shift+Left / Shift+Right go to the
// previous / next bar start and PageUp / PageDown to the previous / next phrase start (both logic.js markTarget, from
// the step cursor `aim` while it holds: TlState; Up / Down are row navigation), , and . cycle n, 1..8 jump to hot cue n (hot cues count from the pad: pad 1 is index 0).
//
// On utsikt (#262 S2b, ADR-073): while a preview shows, the deck holds one `.tl` of two sibling roots, the overview
// strip (overviewStrip.ts) and the timeline's own root (the pins, the waveform's row, the steps and the time), whose
// state is the track, the load, the step size, Compute and its rechecks. The root keeps its nodes across its state
// changes, also when the preview moves to another track (#250 F5), so a focused step or n button keeps the focus.
// This module is the one owner of the fetched timelines (`loadTimeline`, `storeTimeline`, `releaseTimeline`): the
// editor stores its edits here and never changes what it was given.
import type { Dispatch, Step } from "./ui/app.js";
import { type View, viewsOf } from "./ui/view.js";
import type { HostElement } from "./ui/reconcile.js";
import { api, cachedPromise, call, enc, loadCatalogue, on, plural, store } from "./core.js";
import { typing } from "./dom.js";
import { toast } from "./toast.js";
import { clockText, fmtMs } from "./format.js";
import { noModifiers } from "./keys.js";
import { hotCueMs, isPreviewOf, markIn, markTarget, NO_GRID, stepKeyDir } from "./logic.js";
import { onProgress, position, seekAt, seekBeats, seekTo } from "./player.js";
import { phrasesOf } from "./overview.js";
import { overview, type Spec } from "./overviewStrip.js";
import { classed, emptyHost, mountPage, mountRoot, type RootAt } from "./pageRoots.js";
import { pageWorld } from "./pageFrames.js";
import { browserEnv } from "./poll.js";
import type { WaveformWorld } from "./waveformRoot.js";
import { browserStorage, pref } from "./storage.js";
import { forgetSpectra, forgetSpectrum, loadSpectrum, profilesOnce, requestWaveform } from "./waveform.js";
import { fracOf, nextRecheck, outcomeOf } from "./waveformDraw.js";
import { type ComputeState, pickedProfile, profileOf, showProfile, spanOf, waveformRow } from "./waveformParts.js";
import type { ApiCue, ApiTimeline, ApiTrack, WaveformProfile } from "../../types/api.d.ts";

export const STEPS = [1, 4, 8, 16, 32] as const;
const DEFAULT_STEP = 8;
const stepPref = pref(browserStorage, "mdma-beat-step", STEPS.map(String), String(DEFAULT_STEP));

/* ------------------------------------------------------------ the fetched timelines (the one cache) */

// One request per track while it is previewed; a failed one is asked again next time.
const timelines = new Map<string, Promise<ApiTimeline>>();
const timelineOf = (hash: string): Promise<ApiTimeline> => cachedPromise(timelines, hash, () => api("/api/tracks/" + enc(hash) + "/timeline"));

/** What a timeline knows of the track's spectrum: { meta, url, profiles }, { meta: null } (none) or { error }. Never rejects. */
async function spectrumOf(t: Pick<ApiTrack, "spectrum_url">): Promise<Spec> {
  if (!t.spectrum_url) return { meta: null };
  try {
    const meta = await loadSpectrum(t.spectrum_url);
    return meta ? { meta, url: t.spectrum_url, profiles: await profilesOnce() } : { meta: null };
  } catch (e) {
    return { error: e };
  }
}

/** A timeline and its spectrum, as every view of a track gets them. */
export interface Loaded {
  readonly data: ApiTimeline;
  readonly spec: Spec;
}

/** The timeline of track `t` (fetched once while it is previewed) and its spectrum (spectrumOf). Rejects when the timeline can't be fetched. */
export const loadTimeline = (t: Pick<ApiTrack, "hash" | "spectrum_url">): Promise<Loaded> => Promise.all([timelineOf(t.hash), spectrumOf(t)]).then(([data, spec]) => ({ data, spec }));

/**
 * The grid and cues of `hash` as an edit left them (the editor): the timeline kept for it from now on, a new object.
 * One not kept (the preview moved on) is fetched again when next asked for, and the node has the edit.
 */
export function storeTimeline(hash: string, { grid, cues }: Pick<ApiTimeline, "grid" | "cues">): void {
  const was = timelines.get(hash);
  if (was) timelines.set(hash, was.then((data) => ({ ...data, grid, cues })));
}

/** The decks that show a timeline, told when the one of a hash they may show was released. */
const released = new Set<(hash: string) => void>();
const previewing = (hash: string) => isPreviewOf(hash, store.player);

/**
 * Done with the timeline of `hash` (the editor closed). The track being previewed keeps it, and its deck shows what
 * was stored (storeTimeline). Any other track's goes.
 */
export function releaseTimeline(hash: string): void {
  if (previewing(hash)) released.forEach((tell) => tell(hash));
  else timelines.delete(hash);
}

/* ------------------------------------------------------------ the timeline's root */

type Profile = WaveformProfile;

export interface TlState {
  /** The track previewed: another one is loaded anew. */
  readonly hash: string;
  /** Raised by each move to another track, so what is still to answer from an earlier visit (also of this track) is dropped. */
  readonly visit: number;
  /** The spectrum address of the track as last asked with: another one (the catalogue read again) is loaded anew. */
  readonly url: string | null;
  /** The load last asked for, so an older one that answers late is dropped. */
  readonly asked: number;
  readonly load: "loading" | "failed" | Loaded;
  /** The profile shown, null without a waveform. */
  readonly profile: Profile | null;
  /** Beats per step. */
  readonly step: number;
  readonly compute: ComputeState | undefined;
  /** A Compute waveform request is out. */
  readonly asking: boolean;
  /** Where the preview is and how long it is (player.js position), ms. */
  readonly pos: number;
  readonly dur: number;
  /**
   * The step cursor: the mark the last bar or phrase step went to, of which marks. A step goes from it while it
   * holds, so a press before the seek has landed, or one that landed a sample short, still moves on. `landed` once
   * a tick has shown the playhead in its span (logic.js markIn); a tick after that shows it outside lets it go, and
   * so do a beat step, a hot cue, a pin, a click on the strip and another track. Null: steps go from the playhead.
   */
  readonly aim: Aim | null;
}

/** The mark a bar or phrase step went to (TlState.aim). */
export interface Aim {
  readonly marks: "bars_ms" | "phrases_ms";
  readonly ms: number;
  readonly landed: boolean;
}

/** What a preview key does: n beats, the previous or next bar or phrase start, n one size down or up, a hot cue's pad (1..8). */
export type PreviewKey =
  | { readonly kind: "beats"; readonly dir: -1 | 1 }
  | { readonly kind: "mark"; readonly marks: "bars_ms" | "phrases_ms"; readonly dir: -1 | 1 }
  | { readonly kind: "cycle"; readonly dir: -1 | 1 }
  | { readonly kind: "cue"; readonly pad: number };

/** The visit an effect was asked in: its track, and the visit number its answer comes back with. */
interface Visit {
  readonly hash: string;
  readonly visit: number;
}
const visitOf = (s: TlState): Visit => ({ hash: s.hash, visit: s.visit });

/** An answer from visit `visit`: dropped once the root has moved on (tlUpdate). */
type Of<A> = A & { readonly visit: number };

export type TlAction =
  /** The deck was painted: the track previewed and its spectrum address now. */
  | { readonly type: "track"; readonly hash: string; readonly url: string | null }
  /** The timeline kept for `hash` changed (the editor closed): show it, when it is the track shown. */
  | { readonly type: "reload"; readonly hash: string }
  | { readonly type: "loaded"; readonly asked: number; readonly data: ApiTimeline; readonly spec: Spec; readonly profile: Profile | null }
  | { readonly type: "failed"; readonly asked: number }
  | { readonly type: "at"; readonly pos: number; readonly dur: number }
  /** An n button, and , or . (one size down or up, wrapping round). */
  | { readonly type: "n"; readonly n: number }
  | { readonly type: "cycle"; readonly dir: -1 | 1 }
  /** A step button: n beats back (-1) or forward (1). */
  | { readonly type: "beats"; readonly dir: -1 | 1 }
  | { readonly type: "pin"; readonly at_ms: number }
  /** A click on the strip seeked (overviewStrip: the node snaps it). */
  | { readonly type: "picked" }
  /** A preview key as keyAction tells it, at `pos` ms. */
  | { readonly type: "key"; readonly press: PreviewKey; readonly repeat: boolean; readonly pos: number }
  | { readonly type: "profile"; readonly id: string }
  | { readonly type: "compute" }
  /** The node's answer to Compute waveform; null when it failed or wasn't understood (said already). */
  | Of<{ readonly type: "computed"; readonly state: ComputeState | null }>
  /** Recheck number `attempt` is due. */
  | Of<{ readonly type: "due"; readonly attempt: number }>
  /** The spectrum asked for again settled (found, or an error to show), or a tile failed. */
  | Of<{ readonly type: "spec"; readonly spec: Spec; readonly profile: Profile | null }>
  /** The spectrum asked for again isn't there yet; `attempt` is the recheck's, null for none. */
  | Of<{ readonly type: "unsettled"; readonly attempt: number | null }>;

export type TlEffect =
  /** Fetch the timeline of `hash` with its spectrum at `url`, as load number `asked`. */
  | { readonly type: "load"; readonly asked: number; readonly hash: string; readonly url: string | null }
  | { readonly type: "busy"; readonly on: boolean }
  /** Show the strip of `loaded` (the visit's track) with `profile` in place of the one shown; null: none. */
  | (Visit & { readonly type: "strip"; readonly loaded: Loaded | null; readonly profile: Profile | null })
  | { readonly type: "beats"; readonly hash: string; readonly by: number }
  | { readonly type: "seek"; readonly hash: string; readonly ms: number }
  | { readonly type: "toast"; readonly text: string }
  | { readonly type: "step"; readonly n: number }
  | { readonly type: "profile"; readonly profile: Profile }
  | (Visit & { readonly type: "compute" })
  | (Visit & { readonly type: "wait"; readonly ms: number; readonly attempt: number })
  | (Visit & { readonly type: "refresh"; readonly attempt: number | null });

/** Fetch the timeline of the track of `s`, as its last load asked. */
const loadOf = (s: TlState): TlEffect => ({ type: "load", asked: s.asked, hash: s.hash, url: s.url });

/** A deck's timeline of `hash` (spectrum `url`) before it has loaded, `step` beats per step; its first effect asks for it. */
export function tlInitial(hash: string, url: string | null, step: number): Step<TlState, TlEffect> {
  const state: TlState = { hash, visit: 1, url, asked: 1, load: "loading", profile: null, step, compute: undefined, asking: false, pos: 0, dur: 0, aim: null };
  return { state, effects: [loadOf(state)] };
}

const ready = (s: TlState): Loaded | null => (typeof s.load === "object" ? s.load : null);

/** Ask for the timeline again; the one shown stays until it answers (a failed one shows Loading). */
function reload(s: TlState, url = s.url): Step<TlState, TlEffect> {
  const busy = s.load === "failed";
  const next: TlState = { ...s, url, asked: s.asked + 1, load: busy ? "loading" : s.load };
  return { state: next, effects: [...(busy ? [{ type: "busy", on: true } as const] : []), loadOf(next)] };
}

/** Another track, `hash`: loaded anew with the step size kept; its strip goes until it has. */
function moved(s: TlState, hash: string, url: string | null): Step<TlState, TlEffect> {
  const next: TlState = { ...s, hash, visit: s.visit + 1, url, asked: s.asked + 1, load: "loading", profile: null, compute: undefined, asking: false, aim: null };
  return { state: next, effects: [{ type: "busy", on: true }, loadOf(next), { type: "strip", ...visitOf(next), loaded: null, profile: null }] };
}

/** The next wait of the rechecks after "queued", from recheck number `attempt`; after the last, "Not available yet". */
function recheck(s: TlState, attempt: number): Step<TlState, TlEffect> {
  const ms = nextRecheck(attempt);
  return ms === "unavailable" ? { state: { ...s, compute: "unavailable" }, effects: [] } : { state: s, effects: [{ type: "wait", ...visitOf(s), ms, attempt }] };
}

/** The step cursor after a tick at `pos`: landed once the playhead is in its span, gone once it has left it after that. */
function aimAt(aim: Aim | null, l: Loaded | null, pos: number): Aim | null {
  const marks = aim && l?.data.grid?.[aim.marks];
  if (!aim || !marks) return null;
  const inSpan = markIn(marks, pos) === markIn(marks, aim.ms);
  return inSpan ? (aim.landed ? aim : { ...aim, landed: true }) : aim.landed ? null : aim;
}

/** A seek elsewhere than a bar or phrase step (`ms`), which lets go of the step cursor. */
const seekOf = (s: TlState, ms: number): Step<TlState, TlEffect> => ({ state: { ...s, aim: null }, effects: [{ type: "seek", hash: s.hash, ms }] });

/** What a preview key does with the timeline `l` at `pos`. A held key repeats a step or a mark, but says a miss once and changes n or jumps once. */
function keyed(s: TlState, l: Loaded, { press, repeat, pos }: TlAction & { type: "key" }): Step<TlState, TlEffect> {
  const same = { state: s, effects: [] };
  const grid = l.data.grid;
  switch (press.kind) {
    case "beats":
    case "mark": {
      if (!grid) return repeat ? same : { state: s, effects: [{ type: "toast", text: NO_GRID }] };
      if (press.kind === "beats") return tlUpdate(s, { type: "beats", dir: press.dir });
      const to = markTarget(grid[press.marks], s.aim?.ms ?? pos, press.dir);
      return to === null ? same : { state: { ...s, aim: { marks: press.marks, ms: to, landed: false } }, effects: [{ type: "seek", hash: s.hash, ms: to }] };
    }
    case "cycle":
      return repeat ? same : tlUpdate(s, { type: "cycle", dir: press.dir });
    case "cue": {
      if (repeat) return same;
      const at = hotCueMs(l.data.cues, press.pad - 1);
      return at === null ? { state: s, effects: [{ type: "toast", text: "No hot cue " + press.pad }] } : seekOf(s, at);
    }
  }
}

export function tlUpdate(s: TlState, a: TlAction): Step<TlState, TlEffect> {
  const same = { state: s, effects: [] };
  if ("visit" in a && a.visit !== s.visit) return same; // an answer from an earlier visit
  const l = ready(s);
  switch (a.type) {
    case "track":
      if (a.hash !== s.hash) return moved(s, a.hash, a.url);
      return a.url === s.url && s.load !== "failed" ? same : reload(s, a.url);
    case "reload":
      return a.hash === s.hash ? reload(s) : same;
    case "loaded": {
      if (a.asked !== s.asked) return same;
      const loaded = { data: a.data, spec: a.spec };
      return { state: { ...s, load: loaded, profile: a.profile }, effects: [{ type: "busy", on: false }, { type: "strip", ...visitOf(s), loaded, profile: a.profile }] };
    }
    case "failed":
      return a.asked !== s.asked ? same : { state: { ...s, load: "failed" }, effects: [{ type: "busy", on: false }, { type: "strip", ...visitOf(s), loaded: null, profile: null }] };
    case "at": {
      const aim = aimAt(s.aim, l, a.pos);
      return a.pos === s.pos && a.dur === s.dur && aim === s.aim ? same : { state: { ...s, pos: a.pos, dur: a.dur, aim }, effects: [] };
    }
    case "n":
      return a.n === s.step ? same : { state: { ...s, step: a.n }, effects: [{ type: "step", n: a.n }] };
    case "cycle": {
      const at = STEPS.indexOf(s.step as (typeof STEPS)[number]);
      return tlUpdate(s, { type: "n", n: STEPS[(at + a.dir + STEPS.length) % STEPS.length]! });
    }
    case "beats":
      return l && l.data.grid ? { state: { ...s, aim: null }, effects: [{ type: "beats", hash: s.hash, by: a.dir * s.step }] } : same;
    case "pin":
      return seekOf(s, a.at_ms);
    case "picked":
      return s.aim ? { state: { ...s, aim: null }, effects: [] } : same;
    case "key":
      return l ? keyed(s, l, a) : same;
    case "profile": {
      const profile = l && pickedProfile(l.spec, a.id, s.profile);
      return !profile ? same : { state: { ...s, profile }, effects: [{ type: "profile", profile }] };
    }
    case "compute":
      return s.asking || !l ? same : { state: { ...s, asking: true }, effects: [{ type: "compute", ...visitOf(s) }] };
    case "computed": {
      const asked = { ...s, asking: false };
      if (!a.state) return { state: asked, effects: [] };
      const next = { ...asked, compute: a.state };
      if (a.state === "queued") return recheck(next, 0);
      return { state: next, effects: a.state === "complete" ? [{ type: "refresh", ...visitOf(s), attempt: null }] : [] };
    }
    case "due":
      return s.compute === "queued" ? { state: s, effects: [{ type: "refresh", ...visitOf(s), attempt: a.attempt }] } : same;
    case "spec": {
      if (!l) return same;
      const loaded = { data: l.data, spec: a.spec };
      return { state: { ...s, load: loaded, profile: a.profile }, effects: [{ type: "strip", ...visitOf(s), loaded, profile: a.profile }] };
    }
    case "unsettled":
      return a.attempt === null || s.compute !== "queued" ? same : recheck(s, a.attempt + 1);
  }
}

/** What a preview key does (no modifiers but Shift, no text field focused: the caller checks), or null for another key. The one reading of the keys. */
function previewKey(key: string, shift: boolean): PreviewKey | null {
  const dir = key === "ArrowLeft" || key === "PageUp" ? -1 : 1;
  if (key === "ArrowLeft" || key === "ArrowRight") return shift ? { kind: "mark", marks: "bars_ms", dir } : { kind: "beats", dir };
  if (shift) return null;
  if (key === "PageUp" || key === "PageDown") return { kind: "mark", marks: "phrases_ms", dir };
  const n = stepKeyDir(key);
  if (n !== null) return { kind: "cycle", dir: n };
  return /^[1-8]$/.test(key) ? { kind: "cue", pad: Number(key) } : null;
}

/** The action of a preview key at `pos` ms (previewKey), or null for another key. */
export function keyAction(e: { key: string; shiftKey: boolean; repeat: boolean }, pos: number): TlAction | null {
  const press = previewKey(e.key, e.shiftKey);
  return press ? { type: "key", press, repeat: e.repeat, pos } : null;
}

/** How long the track is: the player's duration (`dur`, 0 when it can't say) or the timeline's. */
const totalOf = (l: Loaded, dur: number): number => dur || l.data.duration_ms || 0;

/** The one duration (ms) of the waveform, the phrase lines, the cues, the pins and seeking (waveformParts.ts spanOf). */
const spanOfLoaded = (l: Loaded, dur: number): number => spanOf(l.spec, l.data, dur);

const v = viewsOf<TlAction>();

/** The hot cues as pins over the strip, placed along `span` ms. */
const pinsView = (cues: readonly ApiCue[], span: number): View<TlAction> =>
  v(
    "div",
    { key: "pins", class: "tl-pins" },
    cues
      .filter((c) => c.kind === "hot")
      .map((c, i) => {
        const name = c.label || (c.index != null ? String(c.index + 1) : "•");
        return v("button", { key: i, type: "button", class: "tl-pin", "data-pin": String(i), style: { "--at": fracOf(c.at_ms, span) * 100 + "%" }, title: "Jump to " + name + " · " + fmtMs(c.at_ms), on: { click: { type: "pin", at_ms: c.at_ms } } }, name);
      }),
  );

/**
 * The step buttons, the n buttons and the time. The step buttons are off without a grid (`grid` false, or null while
 * the timeline loads), and say why once it is known there is none. Off is aria-disabled, never disabled: a disabled
 * button loses the focus, and a click without a grid does nothing (tlUpdate).
 */
function controlsView(s: TlState, grid: boolean | null, total: number): View<TlAction> {
  const stepButton = (dir: -1 | 1) => {
    const back = dir < 0;
    const title = grid === false ? NO_GRID : (back ? "Back " : "Forward ") + plural(s.step, "beat") + (back ? " (←" : " (→") + " · Shift+" + (back ? "←" : "→") + " for a bar · " + (back ? "PageUp" : "PageDown") + " for a phrase)";
    return v("button", { key: "beats" + dir, type: "button", class: "btn", "data-beats": String(dir), title, "aria-disabled": grid ? "false" : "true", on: { click: { type: "beats", dir } } }, (back ? "−" : "+") + s.step);
  };
  const n = v("div", { key: "n", class: "seg", role: "group", "aria-label": "Beats per step" }, STEPS.map((k) => v("button", { key: k, type: "button", "data-n": String(k), "aria-pressed": k === s.step ? "true" : "false", on: { click: { type: "n", n: k } } }, String(k))));
  return v("div", { key: "ctl", class: "tl-ctl" }, stepButton(-1), n, stepButton(1), v("span", { key: "time", class: "tl-time num" }, clockText(s.pos, total)));
}

/** The timeline around the strip: the pins (above it, by the CSS), the waveform's row, the controls. Only the controls while loading. */
export function tlView(s: TlState): View<TlAction>[] {
  if (s.load === "loading") return [controlsView(s, null, s.dur)];
  if (s.load === "failed") return [v("span", { class: "kicker" }, "Timeline unavailable")];
  const { data, spec } = s.load;
  return [
    pinsView(data.cues, spanOfLoaded(s.load, s.dur)),
    ...waveformRow<TlAction>(spec, s.profile, (id) => ({ type: "profile", id }), { state: s.compute, compute: { type: "compute" }, asking: s.asking }),
    controlsView(s, !!data.grid, totalOf(s.load, s.dur)),
  ];
}

/* ------------------------------------------------------------ the deck's owner */

/** What a deck's timeline needs from around it; tests give their own frames and timers (`env`). */
export type TimelineWorld = WaveformWorld;

/**
 * Ask the node again for the spectrum of `hash`: what settled it (found, or an error to show), or null. A track that
 * had no spectrum_url may have got one: the catalogue is read again for it (the store is stale).
 */
async function refreshed(hash: string): Promise<Spec | null> {
  let t = store.tracks.get(hash);
  if (t && !t.spectrum_url) {
    await loadCatalogue();
    t = store.tracks.get(hash);
  }
  if (!t || !t.spectrum_url) return null;
  forgetSpectrum(t.spectrum_url);
  const spec = await spectrumOf(t);
  return spec.meta || spec.error ? spec : null;
}

/** The node's answer to Compute waveform as a state; null when it failed (toasted by call) or wasn't understood (toasted here). */
async function computed(hash: string): Promise<ComputeState | null> {
  // A refusal that says the node is too old is a state (outcomeOf), not an error to toast.
  const asked = await call("compute the waveform", () => requestWaveform(hash).then(outcomeOf, (e: { status: number } | null) => outcomeOf(null, e) ?? Promise.reject(e)));
  const state: ComputeState | null = asked.ok ? asked.value : null;
  if (asked.ok && !state) toast("The node's answer to computing the waveform was not understood");
  return state;
}


/** The deck's timeline shown, to which the preview keys go. One deck at a time (the workbench's). */
let keysTo: { readonly dispatch: Dispatch<TlAction>; readonly loaded: () => boolean } | null = null;

/**
 * The timeline of the track being previewed, in `slot` (the deck's): `show(t)` with the track previewed (null: none)
 * on every paint of the deck. One `.tl` and one root while a preview shows: another track is the root's state
 * (`track`), so a focused control keeps its node. The same track's is loaded again only for a spectrum address the
 * drawn one lacked (the catalogue read again: a placeholder track before it loaded, a spectrum computed since), or
 * after a fetch that failed. `stop()` lets the clock and the strip go at once.
 */
export function deckTimeline(slot: HostElement, world: TimelineWorld = pageWorld()) {
  let shown: { readonly dispatch: Dispatch<TlAction>; readonly stop: () => void } | null = null;
  const doc = world.doc;
  const env = world.env ?? browserEnv();

  function mount(t: ApiTrack) {
    const tl = emptyHost(doc, { attrs: { class: "tl", "aria-busy": "true" }, ns: slot.namespaceURI });
    slot.insertBefore(tl, null);
    let stripHost: HostElement | null = null;
    let strip: ReturnType<typeof overview> | null = null;
    let drawn: () => TlState | null = () => null;
    let span = () => 0;
    let dur = 0; // the player's duration at the last tick: the root's and the strip's one duration (spanOf)
    let root: ReturnType<typeof mountRoot<TlState, TlAction, TlEffect>> | null = null;

    const paint = () => {
      const now = position();
      dur = now.dur;
      root?.dispatch({ type: "at", pos: now.pos, dur });
      const { pos } = now;
      const frac = fracOf(pos, span());
      strip?.paint({ head: frac, played: frac });
    };
    const showStrip = ({ hash, visit, loaded, profile }: TlEffect & { type: "strip" }, act: Dispatch<TlAction>) => {
      if (strip) {
        strip.stop();
        stripHost!.removeChild(strip.el as unknown as HostElement);
        strip = null;
      }
      span = () => 0;
      if (!loaded) return;
      const { data, spec } = loaded;
      span = () => spanOfLoaded(loaded, dur);
      strip = overview({
        phrases_ms: phrasesOf(data),
        cues: data.cues.filter((c) => c.kind !== "hot"), // the hot cues are the pins
        span,
        spec,
        profile,
        title: "Click to seek · snaps to the beat when there is one · hold Alt to place freely",
        onPick: (frac, e) => {
          act({ type: "picked" });
          void seekAt(frac, e.altKey, hash, span());
        },
        // A tile that fails to load: the strip again with the error instead of an empty one.
        onFail: (error) => act({ type: "spec", visit, spec: { error }, profile: null }),
      });
      stripHost!.insertBefore(strip.el as unknown as HostElement, null);
      strip.start();
      paint();
    };
    const run = (e: TlEffect, act: Dispatch<TlAction>, at: RootAt<TlState>) => {
      drawn = at.drawn;
      switch (e.type) {
        case "load":
          return void loadTimeline({ hash: e.hash, spectrum_url: e.url }).then(
            ({ data, spec }) => act({ type: "loaded", asked: e.asked, data, spec, profile: profileOf(spec) }),
            () => act({ type: "failed", asked: e.asked }),
          );
        case "busy":
          return e.on ? tl.setAttribute("aria-busy", "true") : tl.removeAttribute("aria-busy");
        case "strip":
          return showStrip(e, act);
        case "beats":
          return void seekBeats(e.by, e.hash);
        // Every seek names the track the timeline is of: one sent as the preview ends is refused by the node
        // instead of moving the track that comes back.
        case "seek":
          return void seekTo(e.ms, { placement: "free", hash: e.hash });
        case "toast":
          return toast(e.text);
        case "step":
          return stepPref.write(String(e.n)); // without storage the choice lasts until the page reloads
        case "profile":
          return showProfile(e.profile, strip);
        case "compute":
          return void computed(e.hash).then((state) => act({ type: "computed", visit: e.visit, state }));
        case "wait": {
          const timer = env.setTimer(() => act({ type: "due", visit: e.visit, attempt: e.attempt }), e.ms);
          return at.onStop(() => env.clearTimer(timer));
        }
        case "refresh":
          return void refreshed(e.hash).then((spec) => act(spec ? { type: "spec", visit: e.visit, spec, profile: profileOf(spec) } : { type: "unsettled", visit: e.visit, attempt: e.attempt }));
      }
    };
    const stopParts = mountPage(tl, [
      classed("tl-strip", (host) => void (stripHost = host)),
      classed("tl-root", (host) => {
        root = mountRoot(host, { init: tlInitial(t.hash, t.spectrum_url || null, Number(stepPref.read())), update: tlUpdate, view: tlView }, world, run);
        return root.stop;
      }),
    ], doc);
    const dispatch: Dispatch<TlAction> = (a) => root?.dispatch(a);
    const tell = (hash: string) => dispatch({ type: "reload", hash }); // dropped unless the root shows `hash`
    released.add(tell);
    const stopProgress = onProgress(paint);
    paint();
    const keys = { dispatch, loaded: () => !!drawn() && typeof drawn()!.load === "object" };
    keysTo = keys;
    return {
      dispatch,
      stop() {
        stopProgress();
        released.delete(tell);
        if (keysTo === keys) keysTo = null;
        strip?.stop();
        stopParts();
        slot.removeChild(tl);
      },
    };
  }

  const stop = () => {
    shown?.stop();
    shown = null;
  };
  return {
    show(t: ApiTrack | null) {
      if (!t) return stop();
      if (shown) shown.dispatch({ type: "track", hash: t.hash, url: t.spectrum_url || null });
      else shown = mount(t);
    },
    stop,
  };
}

/** Forget the timelines when a preview ends, and wire the preview keys. app.js calls it. */
export function init(): void {
  let previewed: string | null = null; // the hash previewed at the last player event
  on("player", () => {
    const now = store.player.preview ? store.player.now : null;
    if (now !== previewed) {
      // The preview ended or moved to another track: what was fetched for the old one goes.
      previewed = now;
      timelines.clear(); // cues may have changed by the next preview
      forgetSpectra(); // a spectrum may have been computed by then: ask the node again so it shows up
    }
  });
  document.addEventListener("keydown", (e: KeyboardEvent) => {
    // A key a row already took (a list's PageUp and PageDown page its rows) is not the timeline's too.
    if (e.defaultPrevented || !store.player.preview || !noModifiers(e) || typing() || !keysTo || !keysTo.loaded()) return;
    const a = keyAction(e, position().pos);
    if (!a) return;
    e.preventDefault();
    keysTo.dispatch(a);
  });
}

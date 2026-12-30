// The editor's scrolling zoomed view (ADR-067 section 2) as an utsikt root on its canvas paint (#262 S2a, ADR-073):
// one canvas with the waveform, the beat, bar and phrase lines and the cue markers, the track scrolling under the
// middle of the view: the cursor there, or the preview playhead while one plays (the cursor is then drawn where it
// is, when in the window). editorLogic.js decides what is where (sceneOf) and the input (grabStep, wheelStep);
// waveformDraw.js draws it (paintScroll). The state holds the window's pages that are ready, keyed by profile,
// size and time, and asks waveform.js for the missing ones (fixed time pages, a small LRU there): the window's
// first, their neighbours once those are in. A page that answers after it left the window, or for another size or
// profile, is dropped. A track without a spectrum draws its lines and cues on the plain backdrop.
//
// The pages are rendered at the canvas's size in device pixels once a resize has settled for RESIZE_MS; meanwhile
// the last picture is stretched over the canvas, as the browser stretched the old bitmap before. The cursor has the
// colour of the overview's head (--ed-cursor of .editor), the playhead --ed-playhead, beat 1 --ed-beat-one and the
// selection --ed-selection, read once when the view starts, and so are your phrases' tints, --phrase-<type>, and the
// colour of their names, --phrase-name (the theme's tokens, #305; one missing is an error). The cue colours are waveformDraw.js CUE_COLOUR.
import type { Step } from "./ui/app.js";
import { paint, type Size, type View, viewsOf } from "./ui/view.js";
import { pageWorld } from "./pageFrames.js";
import { emptyHost } from "./pageRoots.js";
import { debounce } from "./flow.js";
import { gridLines, grabStep, msAt, NO_GRAB, NO_WHEEL, neighbourPages, PHRASE_KINDS, phraseSpans, sceneOf, WHEEL_IDLE_MS, wheelStep, windowOf } from "./editorLogic.js";
import { makeSurface } from "./overview.js";
import { settles, stretch, waveformRoot, type WaveformWorld } from "./waveformRoot.js";
import type { Spec } from "./overviewStrip.js";
import { preparePage } from "./waveform.js";
import { devicePx, paintScroll } from "./waveformDraw.js";
import type { ApiCue, ApiSection, ApiSectionKind, WaveformProfile } from "../../types/api.d.ts";

type Profile = WaveformProfile;
type Grab = typeof NO_GRAB;
type Scene = ReturnType<typeof sceneOf>;
type Lines = ReturnType<typeof gridLines>;

/** What the editor shows: the cursor, the zoom, the preview's playhead (null or absent when none runs), the view's centre and the selection. */
export interface ZoomView {
  readonly cursorMs: number;
  readonly zoomSec: number;
  readonly playheadMs?: number | null;
  readonly viewMs: number;
  readonly selection?: { readonly fromMs: number; readonly toMs: number } | null;
}

/** What of a timeline body the view draws: the grid's lines (none without a grid), the cues and your phrases. */
export interface Timeline {
  readonly grid: Lines | null;
  readonly cues: readonly ApiCue[];
  readonly sections: readonly ApiSection[];
}

/** The canvas's settled size in device pixels, and the ratio it was read at. */
export interface Device {
  readonly width: number;
  readonly height: number;
  readonly dpr: number;
}

/** What the canvas paints: the scene of the window at `size`, and the ready pages in view with where they go. */
export interface ZoomFrame {
  readonly size: Device;
  readonly scene: Scene;
  readonly pages: readonly { readonly surface: CanvasImageSource; readonly x: number }[];
}

export interface ZoomState {
  readonly view: ZoomView;
  readonly profile: Profile | null;
  /** The spectrum's address, null without a waveform: then no page is asked for. */
  readonly url: string | null;
  readonly lines: Lines;
  readonly cues: readonly ApiCue[];
  readonly sections: readonly ApiSection[];
  readonly durationMs: number;
  /** The canvas's size as last observed (CSS px), and the size its pages are rendered at. */
  readonly seen: Size | null;
  readonly size: Device | null;
  /** Page key -> surface: the pages of the window and their neighbours, and no others; and the keys out for one. */
  readonly ready: ReadonlyMap<string, CanvasImageSource>;
  readonly asked: ReadonlySet<string>;
  readonly grab: Grab;
  readonly wheel: { readonly ms: number | null };
  /** Where a drag or a wheel gesture has the cursor: the view is drawn there, whatever plays, until neither goes on. */
  readonly dragMs: number | null;
  readonly frame: ZoomFrame | null;
}

export type ZoomAction =
  | { readonly type: "view"; readonly view: ZoomView }
  | { readonly type: "profile"; readonly profile: Profile }
  | { readonly type: "timeline"; readonly data: Timeline }
  | { readonly type: "sized"; readonly size: Size }
  | { readonly type: "settled"; readonly size: Size; readonly dpr: number }
  | { readonly type: "page"; readonly key: string; readonly surface: CanvasImageSource | null }
  | { readonly type: "failed"; readonly key: string; readonly error: unknown }
  | { readonly type: "down"; readonly x: number }
  | { readonly type: "move"; readonly x: number }
  | { readonly type: "up" }
  | { readonly type: "cancel" }
  /** A click `frac` along the canvas, null when it has no width. */
  | { readonly type: "click"; readonly frac: number | null }
  | { readonly type: "wheel"; readonly deltaX: number; readonly deltaY: number; readonly deltaMode: number }
  | { readonly type: "idle" };

export type ZoomEffect =
  /** Settle on `size` (CSS px): at once for the first, after RESIZE_MS for a later one. */
  | { readonly type: "settle"; readonly size: Size; readonly wait: boolean }
  | { readonly type: "prepare"; readonly key: string; readonly url: string; readonly profile: Profile; readonly width: number; readonly height: number; readonly startSec: number; readonly endSec: number }
  | { readonly type: "scrub"; readonly ms: number }
  | { readonly type: "pick"; readonly ms: number }
  | { readonly type: "fail"; readonly error: unknown }
  /** The wheel moved: it goes idle WHEEL_IDLE_MS after the last; `quiet` ends the wait (a pointerdown ends the gesture). */
  | { readonly type: "idle" }
  | { readonly type: "quiet" };

export const zoomInitial = ({ data, url, profile, view, durationMs }: { data: Timeline; url: string | null; profile: Profile | null; view: ZoomView; durationMs: number }): ZoomState => ({
  view,
  profile,
  url,
  lines: gridLines(data),
  cues: data.cues,
  sections: data.sections,
  durationMs,
  seen: null,
  size: null,
  ready: new Map(),
  asked: new Set(),
  grab: NO_GRAB,
  wheel: NO_WHEEL,
  dragMs: null,
  frame: null,
});

const none = (state: ZoomState): Step<ZoomState, ZoomEffect> => ({ state, effects: [] });

/** What is shown: the editor's view, or centred on where a drag or wheel has the cursor, with no playhead. */
const shownOf = (s: ZoomState): ZoomView => (s.dragMs === null ? s.view : { ...s.view, cursorMs: s.dragMs, playheadMs: null, viewMs: s.dragMs });

/**
 * The frame of the state, with the pages kept to the window and its neighbours, and the asks for the missing ones: the
 * window's first, the neighbours once what is in view is there. `effects` go before the asks.
 */
function planned(s: ZoomState, effects: readonly ZoomEffect[] = []): Step<ZoomState, ZoomEffect> {
  const size = s.size;
  if (!size) return { state: s, effects };
  const shown = shownOf(s);
  const scene = sceneOf({ win: windowOf(shown), widthPx: size.width, dpr: size.dpr, durationMs: s.durationMs, grid: s.lines, cues: [...s.cues], playheadMs: shown.playheadMs ?? null, cursorMs: shown.cursorMs, selection: s.view.selection ?? null, phrases: phraseSpans(s.sections, s.durationMs) });
  const keyOf = (p: { startSec: number; endSec: number }) => [s.profile?.id, size.width, size.height, p.startSec, p.endSec].join("|");
  const visible = new Map(scene.pages.map((p) => [keyOf(p), p]));
  const near = new Map<string, { startSec: number; endSec: number }>([...visible, ...neighbourPages(scene.pages, s.durationMs).map((p) => [keyOf(p), p] as const)]);
  const ready = new Map([...s.ready].filter(([key]) => near.has(key))); // the pages scrolled past are the cache's, not ours
  const asked = new Set([...s.asked].filter((key) => near.has(key)));
  const pages = [...visible].filter(([key]) => ready.has(key)).map(([key, p]) => ({ surface: ready.get(key)!, x: p.x }));
  const asks: ZoomEffect[] = [];
  if (s.url && s.profile) {
    for (const [key, p] of pages.length === visible.size ? near : visible) {
      if (ready.has(key) || asked.has(key)) continue;
      asked.add(key);
      asks.push({ type: "prepare", key, url: s.url, profile: s.profile, width: size.width, height: size.height, startSec: p.startSec, endSec: p.endSec });
    }
  }
  return { state: { ...s, ready, asked, frame: { size, scene, pages } }, effects: [...effects, ...asks] };
}

/** A step of the grab (editorLogic grabStep): a drag scrubs and is drawn where it has the cursor, a click picks. */
function grabbed(s: ZoomState, out: ReturnType<typeof grabStep>, before: readonly ZoomEffect[] = []): Step<ZoomState, ZoomEffect> {
  if (out.state === s.grab && out.scrubTo === undefined && out.pick === undefined && !before.length) return none(s);
  const effects: ZoomEffect[] = [...before];
  let dragMs = s.dragMs;
  if (out.scrubTo !== undefined) {
    dragMs = out.scrubTo;
    effects.push({ type: "scrub", ms: out.scrubTo });
  } else if (!out.state.dragging && s.wheel.ms === null) dragMs = null;
  if (out.pick !== undefined) effects.push({ type: "pick", ms: out.pick });
  const next = { ...s, grab: out.state, dragMs };
  return dragMs === s.dragMs ? { state: next, effects } : planned(next, effects);
}

export function zoomUpdate(s: ZoomState, a: ZoomAction): Step<ZoomState, ZoomEffect> {
  const widthPx = s.seen?.width ?? 0;
  switch (a.type) {
    case "view":
      return planned({ ...s, view: a.view });
    case "profile":
      return a.profile === s.profile ? none(s) : planned({ ...s, profile: a.profile });
    case "timeline":
      return planned({ ...s, lines: gridLines(a.data), cues: a.data.cues, sections: a.data.sections });
    case "sized": {
      if (s.seen && a.size.width === s.seen.width && a.size.height === s.seen.height) return none(s);
      const state = { ...s, seen: a.size };
      if (!a.size.width || !a.size.height) return none(state); // no room yet
      return { state, effects: [{ type: "settle", size: a.size, wait: settles(s.seen) }] };
    }
    case "settled": {
      const size = { width: devicePx(a.size.width, a.dpr), height: devicePx(a.size.height, a.dpr), dpr: a.dpr };
      if (s.size && size.width === s.size.width && size.height === s.size.height && size.dpr === s.size.dpr) return none(s);
      return planned({ ...s, size, ready: new Map() });
    }
    case "page": {
      if (!s.asked.has(a.key)) return none(s); // late: it left the window, or was rendered for another size or profile
      const asked = new Set(s.asked);
      asked.delete(a.key);
      if (!a.surface) return none({ ...s, asked });
      return planned({ ...s, asked, ready: new Map(s.ready).set(a.key, a.surface) });
    }
    case "failed": {
      const asked = new Set(s.asked);
      asked.delete(a.key);
      return { state: { ...s, asked }, effects: [{ type: "fail", error: a.error }] };
    }
    case "down": {
      // A pointerdown ends a wheel gesture, and grabs from what is at the view's centre (the playhead while one plays).
      if (!s.size) return none(s);
      const state = { ...s, wheel: NO_WHEEL };
      return grabbed(state, grabStep(state.grab, { type: "down", x: a.x, baseMs: s.view.viewMs }), [{ type: "quiet" }]);
    }
    case "move":
      return grabbed(s, grabStep(s.grab, { type: "move", x: a.x, zoomSec: s.view.zoomSec, widthPx, durationMs: s.durationMs }));
    case "up":
    case "cancel":
      return grabbed(s, grabStep(s.grab, { type: a.type }));
    case "click": {
      const size = s.size;
      if (!size || a.frac === null || !s.durationMs) return grabbed(s, grabStep(s.grab, { type: "cancel" }));
      return grabbed(s, grabStep(s.grab, { type: "click", ms: msAt(a.frac * size.width, windowOf(shownOf(s)), size.width, s.durationMs) }));
    }
    case "wheel": {
      // Events come faster than the node answers a seek: a gesture adds up from where it got to until the wheel is quiet.
      if (!widthPx || !s.durationMs) return none(s);
      const out = wheelStep(s.wheel, { type: "wheel", deltaX: a.deltaX, deltaY: a.deltaY, deltaMode: a.deltaMode, baseMs: s.view.viewMs, zoomSec: s.view.zoomSec, widthPx, durationMs: s.durationMs });
      return planned({ ...s, wheel: out.state, dragMs: out.scrubTo ?? s.dragMs }, [{ type: "scrub", ms: out.scrubTo! }, { type: "idle" }]);
    }
    case "idle":
      return planned({ ...s, wheel: NO_WHEEL, dragMs: s.grab.dragging ? s.dragMs : null });
  }
}

/** The colours of the editor's marks, read from its custom properties. */
export interface Colours {
  readonly cursor: string;
  readonly playhead: string;
  readonly beatOne: string;
  readonly selection: string;
  /** Each phrase type's tint, and the colour of a phrase's name. */
  readonly phrases: Readonly<Record<ApiSectionKind, string>>;
  readonly phraseName: string;
}

/**
 * The canvas's paint: the frame in device pixels (waveformDraw paintScroll), scaled from the size it was planned at
 * to the canvas's backing size at the device pixel ratio (`ratio`, as the renderer reads it): one to one once
 * settled, stretched while a new size settles.
 */
export const frameDraw = (colours: Colours, ratio: () => number) => (g: CanvasRenderingContext2D, f: ZoomFrame | null, css: Size) => {
  if (!f) return;
  const { size, scene } = f;
  stretch(g, css, ratio(), size.width, size.height);
  paintScroll(g, {
    width: size.width,
    height: size.height,
    dpr: size.dpr,
    cursor: colours.cursor,
    cursorX: scene.cursor ? scene.cursor.x : null,
    head: scene.head && { x: scene.head.x, colour: colours.playhead },
    beatOne: scene.beatOne && { x: scene.beatOne.x, colour: colours.beatOne },
    selection: scene.selection && { ...scene.selection, colour: colours.selection },
    phrases: scene.phrases.map((p) => ({ x: p.x, endX: p.endX, colour: colours.phrases[p.kind], name: p.name, labelX: p.labelX })),
    phraseName: colours.phraseName,
    pages: [...f.pages],
    lines: scene.lines,
    cues: scene.cues,
  });
};

const v = viewsOf<ZoomAction>();

/**
 * The canvas: it paints the frame, tells its size, and hears the pointer (the left button's, captured while it is down),
 * the click and the wheel: owned once there is something to scroll, else the page scrolls. Ctrl+wheel (a pinch) is
 * left to bubble: the editor zooms with it.
 */
export const zoomView = (draw: ReturnType<typeof frameDraw>) => (s: ZoomState): View<ZoomAction>[] => [
  v("canvas", {
    class: "ed-canvas",
    paint: paint(draw, s.frame),
    watch: { resized: (size) => ({ type: "sized", size }) },
    capture: "pointer",
    owns: ["wheel"],
    on: {
      pointerdown: (e) => (e.button === 0 ? { type: "down", x: e.clientX } : null),
      pointermove: (e) => (e.buttons & 1 ? { type: "move", x: e.clientX } : null),
      pointerup: () => ({ type: "up" }),
      pointercancel: () => ({ type: "cancel" }),
      click: (e) => {
        const r = e.currentTarget.getBoundingClientRect();
        return { type: "click", frac: r.width ? (e.clientX - r.left) / r.width : null };
      },
      wheel: (e) => (e.ctrlKey || !s.seen?.width || !s.durationMs ? null : { type: "wheel", deltaX: e.deltaX, deltaY: e.deltaY, deltaMode: e.deltaMode }),
    },
  }),
];

/** What the view needs from around it; tests give their own frames, pages and timers. */
export interface ZoomWorld extends WaveformWorld {
  readonly prepare: (url: string, profile: Profile, w: number, h: number, startSec: number, endSec: number) => Promise<{ surface: CanvasImageSource } | null>;
}

const browserZoom = (): ZoomWorld => ({
  ...pageWorld(),
  prepare: (url, profile, w, h, startSec, endSec) => preparePage(url, profile, w, h, makeSurface, startSec, endSec),
});

export interface ZoomOptions {
  readonly data: Timeline;
  readonly spec: Spec;
  /** The one duration (ms). */
  readonly span: () => number;
  /** The display profile (null without a spectrum); the editor chooses it, setProfile changes it. */
  readonly profile: Profile | null;
  /** Where to begin. */
  readonly view: ZoomView;
  /** A click: the track time under it. */
  readonly onPick: (ms: number) => void;
  /** Every step of a drag or a wheel gesture: where the cursor goes. */
  readonly onScrub: (ms: number) => void;
  /** A page failed to load. */
  readonly onFail: (e: unknown) => void;
}

/**
 * Build the view. Returns { el, start, paint, setProfile, setTimeline, stop }: put `el` on the page, call start(), then
 * paint(view) whenever the view changes, setProfile(profile) for another profile and setTimeline(data) for a timeline
 * with another grid or cues.
 */
export function zoomedView(o: ZoomOptions, world: ZoomWorld = browserZoom()) {
  const el = emptyHost(world.doc, { attrs: { class: "ed-scroll", title: "Click to move the cursor, drag to scrub" } }) as unknown as HTMLElement;
  const url = o.spec.meta ? o.spec.url ?? null : null;
  const root = waveformRoot<ZoomState, ZoomAction, ZoomEffect>(el, world, url);
  const { ratio } = root;
  const idle = debounce((act: (a: ZoomAction) => void) => act({ type: "idle" }), WHEEL_IDLE_MS, world.env);
  const run = (e: ZoomEffect, act: (a: ZoomAction) => void) => {
    switch (e.type) {
      case "settle":
        return root.settle(e.wait, () => act({ type: "settled", size: e.size, dpr: ratio() }));
      case "prepare":
        return void world.prepare(e.url, e.profile, e.width, e.height, e.startSec, e.endSec).then(
          (done) => act({ type: "page", key: e.key, surface: done ? done.surface : null }),
          (error) => act({ type: "failed", key: e.key, error }),
        );
      case "scrub":
        return o.onScrub(e.ms);
      case "pick":
        return o.onPick(e.ms);
      case "fail":
        return void (!root.stopped() && el.isConnected && o.onFail(e.error));
      case "idle":
        return idle(act);
      case "quiet":
        return idle.cancel();
    }
  };
  return {
    el,
    start() {
      const css = getComputedStyle(el);
      const colour = (name: string, fallback: string) => css.getPropertyValue(name).trim() || fallback;
      // The phrases' tokens have no stand-in: a theme without one is a fault of the page, said as its other missing pieces are.
      const token = (name: string) => {
        const value = css.getPropertyValue(name).trim();
        if (!value) throw new Error("the theme has no " + name + " (app.css)");
        return value;
      };
      const phrases = Object.fromEntries(PHRASE_KINDS.map((k) => [k.kind, token("--phrase-" + k.kind)])) as Record<ApiSectionKind, string>;
      const colours = { cursor: colour("--ed-cursor", "#00e5ff"), playhead: colour("--ed-playhead", "#ff9100"), beatOne: colour("--ed-beat-one", "#c06bff"), selection: colour("--ed-selection", "rgba(0,229,255,0.22)"), phrases, phraseName: token("--phrase-name") };
      const init = zoomInitial({ data: o.data, url, profile: o.profile, view: o.view, durationMs: o.span() || 0 });
      root.start({ init: { state: init, effects: [] }, update: zoomUpdate, view: zoomView(frameDraw(colours, ratio)) }, run);
    },
    paint(view: ZoomView) {
      root.dispatch({ type: "view", view });
    },
    /** Draw with another profile: the page keys carry the profile id, so the old one's pages are let go. */
    setProfile(profile: Profile) {
      root.dispatch({ type: "profile", profile });
    },
    /** Draw another grid, other cues or other phrases (an edit). */
    setTimeline(data: Timeline) {
      root.dispatch({ type: "timeline", data });
    },
    stop() {
      idle.cancel();
      root.stop();
    },
  };
}

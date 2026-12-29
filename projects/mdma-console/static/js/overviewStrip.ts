// The overview strip of a track (ADR-054 section 5, ADR-067 section 2) as an utsikt root on its canvas paint
// (ADR-068 §2, #262 S5.9): the waveform when the track has a spectrum, else a plain bar, with phrase lines, cue
// markers (coloured and lettered like the scrolling view's), your phrases tinted by type (#305) and a head (the playhead of a preview, the cursor of
// the editor), and the visible window when one is given. Never beats or bars: those belong to a zoomed-in view.
// The preview deck's timeline (timeline.ts) and the editor (editorShell.ts) both use it. In the editor the wheel scrolls
// it too (`onScroll`, at the strip's scale); the deck's strip leaves the wheel to the page. The phrase lines and the
// cue markers are the state's (`marks`, #262 S2c): an edit in the editor gives the new ones, and the strip keeps its canvas.
//
// The waveform is rendered off screen (waveform.js prepareSurface, which caches tiles and surfaces) when the
// canvas gets a size, a new size that has settled for RESIZE_MS, or another profile; the surface comes back as
// an action, and the canvas paints it with the played part dimmed. The renderer paints when the picture or
// the canvas's size changes, so a tick of the playhead only copies a surface; the head line, the window and
// the plain bar's fill are elements over it, placed by custom properties.
import type { Step } from "./ui/app.js";
import { paint, type Size, type View, viewsOf } from "./ui/view.js";
import { pageWorld } from "./pageFrames.js";
import { emptyHost } from "./pageRoots.js";
import { prepareSurface } from "./waveform.js";
import { CUE_COLOUR, cueOnTop, cueText, devicePx, fracOf, isLoop, LOOP_FILL, paintFrame } from "./waveformDraw.js";
import { wheelPx } from "./wheel.js";
import { makeSurface } from "./overview.js";
// The settling, the stretch and the spectrum's hold are shared with the editor's zoomed view (zoomedView.ts).
import { settles, stretch, waveformRoot, type WaveformWorld } from "./waveformRoot.js";
import { phraseSpans } from "./editorLogic.js";
import type { ApiCue, ApiSection, ApiSectionKind, WaveformProfile, WaveformProfiles } from "../../types/api.d.ts";

type Profile = WaveformProfile;
/** What a strip knows of the track's spectrum (timeline.ts spectrumOf): its meta, address and the node's profiles, none, or an error. */
export interface Spec {
  readonly meta?: unknown;
  readonly url?: string;
  readonly profiles?: WaveformProfiles;
  readonly error?: unknown;
}

/** A surface rendered at `w` by `h` device pixels for the profile `id`, and how much of it is dimmed as played. */
export interface Picture {
  readonly surface: CanvasImageSource;
  readonly w: number;
  readonly h: number;
  readonly played: number;
}

export interface StripState {
  /** Where the head line is and how much is played, 0..1; the visible window, 0..1, or null. */
  readonly head: number;
  readonly played: number;
  readonly window: { readonly from: number; readonly to: number } | null;
  /** The editor's selection, 0..1, or null. */
  readonly selection: { readonly from: number; readonly to: number } | null;
  /** The profile drawn, null without a waveform. */
  readonly profile: Profile | null;
  /** The phrase lines and cue markers, as fractions along the strip. */
  readonly marks: StripMarks;
  /** The canvas's size in CSS px, once observed. */
  readonly size: Size | null;
  /** The render last asked for, so an older one that answers late is dropped. */
  readonly asked: number;
  /** What the canvas paints; null till a surface is rendered. */
  readonly picture: Picture | null;
}

export type StripAction =
  | { readonly type: "at"; readonly head: number; readonly played: number; readonly window: StripState["window"]; readonly selection?: StripState["selection"] }
  | { readonly type: "sized"; readonly size: Size }
  | { readonly type: "profile"; readonly profile: Profile }
  /** Other phrase lines and cues (an edit in the editor): drawn over the same canvas. */
  | { readonly type: "marks"; readonly marks: StripMarks }
  | { readonly type: "rendered"; readonly asked: number; readonly surface: CanvasImageSource; readonly w: number; readonly h: number }
  | { readonly type: "pick"; readonly frac: number; readonly alt: boolean }
  /** The wheel scrolled `px` CSS px (editorLogic wheelPx) over a bar `width` px wide. */
  | { readonly type: "wheel"; readonly px: number; readonly width: number };

export type StripEffect =
  /** Render the waveform at `size` (CSS px) with `profile`; `settle` waits for a resize to settle first. */
  | { readonly type: "render"; readonly asked: number; readonly size: Size; readonly profile: Profile; readonly settle: boolean }
  | { readonly type: "pick"; readonly frac: number; readonly alt: boolean }
  /** Scroll to `frac` along the strip. */
  | { readonly type: "scroll"; readonly frac: number };

/** No phrase lines, no cues and no phrases of yours. */
export const NO_MARKS: StripMarks = { phrases: [], cues: [], sections: [] };

export const stripInitial = (profile: Profile | null, marks: StripMarks = NO_MARKS): StripState => ({ head: 0, played: 0, window: null, selection: null, profile, marks, size: null, asked: 0, picture: null });

/** Ask for a render of the waveform at the state's size, when it has one and a waveform. */
function render(s: StripState, settle: boolean): Step<StripState, StripEffect> {
  if (!s.profile || !s.size || !s.size.width) return { state: s, effects: [] };
  const asked = s.asked + 1;
  return { state: { ...s, asked }, effects: [{ type: "render", asked, size: s.size, profile: s.profile, settle }] };
}

type Span = { readonly from: number; readonly to: number } | null;
/** The span `next`, as the same object as `was` when it is equal: an unchanged tick changes no state. */
const sameSpan = (next: Span, was: Span): Span => (next && was && next.from === was.from && next.to === was.to ? was : next);

export function stripUpdate(s: StripState, a: StripAction): Step<StripState, StripEffect> {
  switch (a.type) {
    case "at": {
      const window = sameSpan(a.window, s.window);
      const selection = sameSpan(a.selection ?? null, s.selection);
      if (a.head === s.head && a.played === s.played && window === s.window && selection === s.selection) return { state: s, effects: [] };
      const picture = s.picture && s.picture.played !== a.played ? { ...s.picture, played: a.played } : s.picture;
      return { state: { ...s, head: a.head, played: a.played, window, selection, picture }, effects: [] };
    }
    case "sized":
      if (s.size && a.size.width === s.size.width && a.size.height === s.size.height) return { state: s, effects: [] };
      return render({ ...s, size: a.size }, settles(s.size));
    case "profile":
      return a.profile === s.profile ? { state: s, effects: [] } : render({ ...s, profile: a.profile }, false);
    case "marks":
      return { state: { ...s, marks: a.marks }, effects: [] };
    case "rendered":
      if (a.asked !== s.asked) return { state: s, effects: [] };
      return { state: { ...s, picture: { surface: a.surface, w: a.w, h: a.h, played: s.played } }, effects: [] };
    case "pick":
      return { state: s, effects: [{ type: "pick", frac: a.frac, alt: a.alt }] };
    case "wheel": {
      // The head moves at once, so events that come before the next paint add up from where the last one went.
      if (!(a.width > 0)) return { state: s, effects: [] };
      const head = fracOf(s.head + a.px / a.width, 1);
      return { state: { ...s, head }, effects: [{ type: "scroll", frac: head }] };
    }
  }
}

/** What the canvas paints with: `draw(g, picture, size)`, hoisted once per strip so a paint comes only with new data. */
type PictureDraw = (g: CanvasRenderingContext2D, p: Picture | null, size: Size) => void;

/**
 * The canvas's paint: the surface, rendered in device pixels, with the played part dimmed (waveformDraw.js
 * paintFrame), scaled from the size it was rendered at to the canvas's backing size at the device pixel ratio
 * (`ratio`, as the renderer reads it). One to one once rendered at this size; while a new size settles the
 * old surface is stretched over the canvas, as the browser stretched the old bitmap before.
 */
export const pictureDraw = (ratio: () => number): PictureDraw => (g, p, size) => {
  if (!p) return;
  stretch(g, size, ratio(), p.w, p.h);
  paintFrame(g, p.surface, p.w, p.h, p.played);
};

/** The marks of a strip as fractions along it: its phrase lines and cues. */
export interface StripMarks {
  readonly phrases: readonly number[];
  /** A loop has its `end` too; `top` puts the marker where the pads are (waveformDraw cueOnTop). */
  readonly cues: readonly { readonly at: number; readonly end?: number; readonly kind: string; readonly text: string; readonly top: boolean }[];
  /** Your phrases (#305): each from its start `at` to the next start or the end `end`, with its type and name. */
  readonly sections: readonly { readonly at: number; readonly end: number; readonly kind: ApiSectionKind; readonly name: string }[];
}

/** What a strip draws that never changes: its title, and whether it has a waveform and the wheel scrolls it. */
export interface StripFrame {
  readonly title: string;
  readonly waveform: boolean;
  /** Whether the wheel scrolls it (the editor's strip, on a track with a duration); else the page scrolls. */
  readonly scrolls: boolean;
}

const v = viewsOf<StripAction>();
const pct = (frac: number) => frac * 100 + "%";

/** The strip: the bar (a click on it picks the fraction along it), its canvas or plain fill, the marks, the window and the head. */
export const stripView = (frame: StripFrame, draw: PictureDraw) => (s: StripState): View<StripAction>[] => [
  v(
    "div",
    {
      class: frame.waveform ? "tl-bar wf" : "tl-bar",
      title: frame.title,
      on: {
        click: (e) => {
          const r = e.currentTarget.getBoundingClientRect();
          return r.width ? { type: "pick", frac: fracOf(e.clientX - r.left, r.width), alt: e.altKey } : null;
        },
        // Ctrl+wheel (a pinch) is left to bubble: the editor zooms with it.
        wheel: (e) => {
          const width = e.currentTarget.getBoundingClientRect().width;
          return frame.scrolls && width && !e.ctrlKey ? { type: "wheel", px: wheelPx(e, width), width } : null;
        },
      },
      owns: frame.scrolls ? ["wheel"] : [],
    },
    frame.waveform
      ? v("canvas", { class: "tl-canvas", paint: paint(draw, s.picture), watch: { resized: (size) => ({ type: "sized", size }) } })
      : v("div", { class: "tl-fill", style: { "--w": pct(s.played) } }),
    // A phrase of yours is a tint in its type's colour (the theme's --phrase-<type>), its name at its start.
    s.marks.sections.map((p) => v("i", { class: "tl-sec", "aria-hidden": "true", "data-text": p.name, style: { "--sec": "var(--phrase-" + p.kind + ")", "--at": pct(p.at), "--w": pct(p.end - p.at) } })),
    s.marks.phrases.map((at) => v("i", { class: "tl-phrase", "aria-hidden": "true", style: { "--at": pct(at) } })),
    // A hot cue's (or hot loop's) marker sits at the top, the others' at the bottom; a loop is a band from its start to its end under it.
    s.marks.cues.flatMap((c) => {
      const colour = CUE_COLOUR[c.kind as keyof typeof CUE_COLOUR] ?? "";
      return [
        ...(c.end === undefined ? [] : [v("i", { class: "tl-loop", "aria-hidden": "true", style: { "--at": pct(c.at), "--w": pct(c.end - c.at), "--cue": LOOP_FILL } })]),
        v("i", { class: "tl-cue tl-cue-" + (c.top ? "top" : "bottom"), "aria-hidden": "true", "data-text": c.text, style: { "--at": pct(c.at), "--cue": colour } }),
      ];
    }),
    s.selection ? v("i", { class: "tl-sel", "aria-hidden": "true", style: { "--at": pct(s.selection.from), "--w": pct(s.selection.to - s.selection.from) } }) : null,
    s.window ? v("i", { class: "tl-win", "aria-hidden": "true", style: { "--at": pct(s.window.from), "--w": pct(s.window.to - s.window.from) } }) : null,
    v("i", { class: "tl-head", "aria-hidden": "true", style: { "--at": pct(s.head) } }),
  ),
];

/** What a strip needs from around it; tests give their own frames, renders and timers. */
export interface StripWorld extends WaveformWorld {
  readonly prepare: (url: string, profile: Profile, w: number, h: number) => Promise<{ surface: CanvasImageSource } | null>;
}

const browserStrip = (): StripWorld => ({
  ...pageWorld(),
  prepare: (url, profile, w, h) => prepareSurface(url, profile, w, h, makeSurface),
});

export interface StripOptions {
  readonly phrases_ms: readonly number[];
  readonly cues: readonly ApiCue[];
  /** Your phrases, tinted by type. */
  readonly sections: readonly ApiSection[];
  /** The one duration (ms) of waveform, lines and click. */
  readonly span: () => number;
  readonly spec: Spec;
  /** The profile drawn (its owner chooses it, waveformDraw.js chosenProfile); null without a waveform. */
  readonly profile: Profile | null;
  readonly title: string;
  /** A click on the strip, `frac` 0..1 along it. */
  readonly onPick: (frac: number, e: { altKey: boolean }) => void;
  /** A tile failed to load. */
  readonly onFail: (e: unknown) => void;
  /**
   * The wheel or trackpad scrolled the strip to `ms`, at the strip's scale (its width is the track). Without it the strip leaves
   * the wheel to the page: the preview deck's strip must not seek what plays while the page scrolls.
   */
  readonly onScroll?: (ms: number) => void;
}

/** The marks of the 16-bar lines `phrases_ms`, `cues` and your phrases `sections` along `span` ms. */
const marksOf = (phrases_ms: readonly number[], cues: readonly ApiCue[], sections: readonly ApiSection[], span: number): StripMarks => ({
  phrases: phrases_ms.map((ms) => fracOf(ms, span)),
  cues: cues.map((c) => ({ at: fracOf(c.at_ms, span), ...(isLoop(c) ? { end: fracOf(c.end_ms, span) } : {}), kind: c.kind, text: cueText(c), top: cueOnTop(c) })),
  sections: phraseSpans(sections, span).map((p) => ({ at: fracOf(p.fromMs, span), end: fracOf(p.toMs, span), kind: p.kind, name: p.name })),
});

/**
 * Build the strip. Returns { el, start, paint, setProfile, setMarks, profile, stop }: put `el` on the page, then call
 * start(), and paint({ head, played }, visible, selected) on every tick: `head` is where the head line goes and `played`
 * how much of the strip is dimmed (a playhead passes both; a cursor only the head), both 0..1; `visible` (the zoomed
 * view's window) is { from_ms, to_ms } or omitted, and `selected` (the editor's selection, editorLogic selectionSpan) { fromMs, toMs } or omitted.
 */
export function overview(o: StripOptions, world: StripWorld = browserStrip()) {
  const el = emptyHost(world.doc) as unknown as HTMLElement;
  const meta = o.spec.meta ? o.spec : null;
  let profile: Profile | null = meta ? o.profile : null;
  const frame: StripFrame = { title: o.title, waveform: !!meta, scrolls: !!o.onScroll && o.span() > 0 };
  const root = waveformRoot<StripState, StripAction, StripEffect>(el, world, meta ? meta.url! : null);
  const { ratio } = root;
  const draw = pictureDraw(ratio);
  const renderNow = (e: StripEffect & { type: "render" }, act: (a: StripAction) => void) => {
    const r = ratio();
    const [w, hh] = [devicePx(e.size.width, r), devicePx(e.size.height, r)];
    world.prepare(meta!.url!, e.profile, w, hh).then(
      (done) => done && act({ type: "rendered", asked: e.asked, surface: done.surface, w, h: hh }),
      // A tile failed (not kept, so the next draw asks again): say so instead of an empty strip.
      (err) => !root.stopped() && o.onFail(err),
    );
  };
  const run = (e: StripEffect, act: (a: StripAction) => void) => {
    if (e.type === "pick") {
      if (o.span()) o.onPick(e.frac, { altKey: e.alt });
    } else if (e.type === "scroll") o.onScroll?.(e.frac * o.span());
    else root.settle(e.settle, () => renderNow(e, act));
  };
  return {
    el,
    start() {
      root.start({ init: { state: stripInitial(profile, marksOf(o.phrases_ms, o.cues, o.sections, o.span())), effects: [] }, update: stripUpdate, view: stripView(frame, draw) }, run);
    },
    paint({ head, played }: { head: number; played: number }, visible: { from_ms: number; to_ms: number } | null = null, selected: { fromMs: number; toMs: number } | null = null) {
      const frac = (fromMs: number, toMs: number) => ({ from: fracOf(fromMs, o.span()), to: fracOf(toMs, o.span()) });
      root.dispatch({ type: "at", head, played, window: visible && frac(visible.from_ms, visible.to_ms), selection: selected && frac(selected.fromMs, selected.toMs) });
    },
    setProfile(p: Profile) {
      profile = p;
      root.dispatch({ type: "profile", profile: p });
    },
    /** Draw the 16-bar lines `phrases_ms`, `cues` and your phrases `sections` (an edit moved them) over the same canvas. */
    setMarks(phrases_ms: readonly number[], cues: readonly ApiCue[], sections: readonly ApiSection[]) {
      root.dispatch({ type: "marks", marks: marksOf(phrases_ms, cues, sections, o.span()) });
    },
    profile: () => profile,
    stop: root.stop,
  };
}

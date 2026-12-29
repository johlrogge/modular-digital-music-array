// The beat grid editor (ADR-067) as one pure utsikt App (#262 S2c, ADR-073): its state, one `update`, and its effects
// as data, which the shell (editorShell.ts) performs. The App draws the head (the title, the zoom, the grid's readout,
// the click, the status line, the time and Close), the help and the load's note; the foot (footView: the waveform's
// row and the keymap) is a sibling root, and so are the overview strip (overviewStrip.ts) and the zoomed view
// (zoomedView.ts). The App reaches them only through effects (`views`, `paint`, `timeline`, `profile`, `foot`).
//
// What it holds: the load (`loading | failed | ready`; ready holds the timeline as the edits left it, the spectrum, the
// profile, the cursor, the view's centre and where '' goes back to), the keys (editorKeys.js), the zoom, the click, the
// preview (whose it is: `none`, `asked` (a start sent) or `ours` (the node said it plays the editor's start); and
// `pending`, a Space request out, which any of the three may have), the edits (`inFlight`, `queued` with the cursor each was pressed at, `heard`: one that a click would hear went
// through), the playhead as last drawn (editorLogic smoothPlayhead, one frame at a time), and the player as the store
// last said (`PlayerNow`, told on every player event). What the node and the player say comes in as actions: the update
// reads no page.
//
// The rules are editorKeys.js's and editorLogic.js's (unchanged from editor.js): Esc's order, what a key does, the
// preview's decisions, the edit's request (built when it is sent, from what the edit before it left) and what shows
// after it (a 409 shows the node's grid).
import type { Step } from "./ui/app.js";
import { type View, viewsOf } from "./ui/view.js";
import { KEYMAP, editorKey, initialKeys, keymapMode, keymapOfMode, pendingText } from "./editorKeys.js";
import {
  ADOPT_KEY, adoptable, adopted, cueOwnerText, NOT_ADOPTED, REVERT_KEY, theirsAt,
  afterPause, afterStart, beatAt, changesGrid, editRequest, editShown, editUnreadable, followPlayhead, gridEditWhat, gridReadout, isJumpKind, jumpTarget, jumpTo, motionMiss, motionStops,
  NO_GRID_FOR_CLICK, NO_PINCH, overviewRect, pinchStep, previewDecision, restartAfterEdit, selectedSpan, selectionAnchor, selectionText, smoothPlayhead, toggleClick, windowOf, zoomBy,
} from "./editorLogic.js";
import { clockText, plural } from "./format.js";
import { motionTarget } from "./logic.js";
import { fracOf } from "./waveformDraw.js";
import { pickedProfile, spanOf, waveformRow } from "./waveformParts.js";
import type { Spec } from "./overviewStrip.js";
import type { ZoomView } from "./zoomedView.js";
import type { ApiCue, ApiCueOwner, ApiGrid, ApiSection, ApiTimeline, WaveformProfile } from "../../types/api.d.ts";

type Profile = WaveformProfile;
type KeyState = ReturnType<typeof initialKeys>;
/** Which keymap shows (editorKeys.js keymapMode). */
type KeyMode = ReturnType<typeof keymapMode>;
/** A key as editorKeys.js keyOf reads it. */
export type KeyPress = Parameters<typeof editorKey>[1];
/** What a key does (editorKeys.js editorKey's effect). */
// deno-lint-ignore no-explicit-any
type KeyEffect = any;

/** A drawn playhead this near a frozen prediction has settled: no more frames. */
const SETTLED_MS = 0.5;

/** The player as the store says: whether this track is the preview, and whether it is paused. */
export interface PlayerNow {
  readonly previewing: boolean;
  readonly paused: boolean;
}

/** The timeline as the editor shows it: the node's, with the grid and cues the last edit left. */
export type Shown = Pick<ApiTimeline, "duration_ms" | "grid" | "cues" | "cue_owner" | "sections">;

/** The preview: whose it is (none; a start the editor `asked` for; `ours`, the node said it plays it), and whether a Space request is out. */
export interface Preview {
  readonly own: "none" | "asked" | "ours";
  /** A Space request (start, pause or resume) is out: another Space does nothing meanwhile. */
  readonly pending: boolean;
}

export interface Ready {
  readonly timeline: Shown;
  readonly spec: Spec;
  /** The profile drawn, null without a waveform. */
  readonly profile: Profile | null;
  readonly cursorMs: number;
  /** The centre of the zoomed view and of the overview's window, and the base of the next scroll (editorLogic windowOf). */
  readonly viewMs: number;
  /** Where the cursor was before the last jump or pause: what '' goes back to. */
  readonly back: number | null;
}

/** An edit key pressed: what it does, and where the cursor was then (a bar, phrase or cue goes there). */
export interface Edit {
  readonly effect: KeyEffect;
  readonly at: number;
}

export interface EdState {
  readonly hash: string;
  readonly title: string;
  readonly load: "loading" | "failed" | Ready;
  readonly keys: KeyState;
  readonly zoomSec: number;
  /** The metronome: the previews the editor starts tick along the grid (c). */
  readonly click: boolean;
  readonly preview: Preview;
  readonly edits: { readonly inFlight: Edit | null; readonly queued: readonly Edit[]; readonly heard: boolean };
  /** The preview's playhead as last drawn (`shown`; null: none), and when its last frame ran. */
  readonly smooth: { readonly shown: number; readonly target: number } | null;
  readonly lastFrame: number | null;
  /** A frame is asked for. */
  readonly waking: boolean;
  /** A pinch (Ctrl+wheel) gathering (editorLogic pinchStep). */
  readonly pinch: { readonly px: number };
  readonly player: PlayerNow;
  /** Closed: nothing more is done. */
  readonly closed: boolean;
}

/** What the node answered an edit (core.js call): the 200's body, or the failure with the 409's body. */
export interface Sent {
  readonly ok: boolean;
  readonly value?: unknown;
  readonly error?: { readonly body?: unknown } | null;
}

/** The pause's answer, as afterPause reads the store's player. */
export type PausedPlayer = Parameters<typeof afterPause>[1];

export type EdAction =
  | { readonly type: "loaded"; readonly data: Shown; readonly spec: Spec; readonly profile: Profile | null }
  | { readonly type: "failed" }
  | { readonly type: "key"; readonly press: KeyPress }
  /** The Close button, and a change of page (`follow` false: the row it came from may be another one now). */
  | { readonly type: "close"; readonly follow: boolean }
  /** A click on the overview, `frac` along it; one on the zoomed view, at `ms`. */
  | { readonly type: "pick"; readonly frac: number }
  | { readonly type: "jump"; readonly ms: number }
  /** A wheel over the overview, a drag or wheel over the zoomed view: the cursor goes to `ms`. */
  | { readonly type: "scroll"; readonly ms: number }
  /** A waveform tile failed: the views again, without the waveform. */
  | { readonly type: "tileFailed"; readonly error: unknown }
  | { readonly type: "profile"; readonly id: string }
  | { readonly type: "pinch"; readonly deltaY: number; readonly deltaMode: number; readonly widthPx: number }
  | { readonly type: "pinchIdle" }
  /** A frame at `t` ms, the predicted playhead then (editorLogic playheadMs; null: none). */
  | { readonly type: "frame"; readonly t: number; readonly target: number | null; readonly paused: boolean }
  /** The progress was drawn (player.js onProgress), with the playhead's prediction now. */
  | { readonly type: "progress"; readonly target: number | null }
  | { readonly type: "player"; readonly player: PlayerNow }
  | { readonly type: "started"; readonly ok: boolean; readonly space: boolean }
  | { readonly type: "paused"; readonly player: PausedPlayer }
  | { readonly type: "resumed" }
  | { readonly type: "sent"; readonly sent: Sent }
  /** What a key's effect does, from a button or a confirm's yes (the offer and the revert, #250 C4). */
  | { readonly type: "do"; readonly effect: KeyEffect };

export type EdEffect =
  | { readonly type: "load" }
  /** The key was the editor's: its default is not taken. */
  | { readonly type: "taken" }
  /** Mount the strip and the zoomed view anew on `ready`. */
  | { readonly type: "views"; readonly ready: Ready; readonly view: ZoomView }
  /** Where the strip's head, window and selection go, and what the zoomed view shows. */
  | { readonly type: "paint"; readonly strip: StripPaint; readonly zoom: ZoomView }
  /** An edit left this grid, these cues and these phrase starts: kept (timeline.ts storeTimeline), and drawn by both views (the grid has the lines). */
  | { readonly type: "timeline"; readonly grid: ApiGrid | null; readonly cues: readonly ApiCue[]; readonly cue_owner?: ApiCueOwner; readonly sections: readonly ApiSection[] }
  | { readonly type: "profile"; readonly profile: Profile }
  | { readonly type: "foot"; readonly foot: FootState }
  /** An edit to send; `theirs`: a cue not yours shows where a delete aimed (editorLogic theirsAt), which a refusal says. */
  | { readonly type: "send"; readonly what: string; readonly path: string; readonly body: unknown; readonly effect: KeyEffect; readonly theirs: boolean }
  /** Ask before going back to rekordbox's cues (it drops cue edits); a yes is `yes`. */
  | { readonly type: "confirm"; readonly yes: EdAction }
  | { readonly type: "seek"; readonly ms: number }
  | { readonly type: "start"; readonly fromMs: number; readonly click: boolean; readonly space: boolean }
  | { readonly type: "pause" }
  | { readonly type: "resume" }
  | { readonly type: "back" }
  | { readonly type: "toast"; readonly text: string }
  /** Like the editor's track, or unlike it (ml), as the page's m does. */
  | { readonly type: "like" }
  /** The step size n (, and .) is `n` beats now: the deck's too (timeline.ts setStep). */
  | { readonly type: "step"; readonly n: number }
  /** Keep the zoom (seconds visible) on this device. */
  | { readonly type: "zoom"; readonly sec: number }
  /** A pinch moved: it goes idle WHEEL_IDLE_MS after the last. */
  | { readonly type: "pinchIdle" }
  /** Ask for a frame (the playhead moves). */
  | { readonly type: "wake" }
  /** Leave: `follow` for the focus's return, `hold` to swallow the held Esc's repeats. */
  | { readonly type: "close"; readonly follow: boolean; readonly hold: boolean };

/** What the strip paints: the head (the cursor) 0..1, the zoomed view's window and the selection, in ms. */
export interface StripPaint {
  readonly head: number;
  readonly window: { readonly from_ms: number; readonly to_ms: number };
  readonly selection: { readonly fromMs: number; readonly toMs: number } | null;
}

/** What the foot draws: the spectrum (null while loading), the profile, the keys (their mode picks the keymap). */
export interface FootState {
  readonly spec: Spec | null;
  readonly profile: Profile | null;
  readonly mode: KeyMode;
}

export function edInitial(hash: string, title: string, zoomSec: number, player: PlayerNow): Step<EdState, EdEffect> {
  return {
    state: { hash, title, load: "loading", keys: initialKeys(), zoomSec, click: false, preview: { own: "none", pending: false }, edits: { inFlight: null, queued: [], heard: false }, smooth: null, lastFrame: null, waking: false, pinch: NO_PINCH, player, closed: false },
    effects: [{ type: "load" }],
  };
}

const readyOf = (s: EdState): Ready | null => (typeof s.load === "object" ? s.load : null);
/** The one duration (ms) of the waveform, the lines and a click (waveformParts.ts spanOf). */
const spanAt = (r: Ready): number => spanOf(r.spec, r.timeline);
const selectionOf = (s: EdState, r: Ready) => selectedSpan(s.keys.selection, r.timeline.grid, r.cursorMs);
const mine = (s: EdState) => s.preview.own !== "none";
/** The preview's playhead as last drawn; null: none. */
const headOf = (s: EdState): number | null => s.smooth?.shown ?? null;
/** The preview with `own` and/or `pending` changed. */
const previewed = (s: EdState, change: Partial<Preview>): EdState => ({ ...s, preview: { ...s.preview, ...change } });
const decided = (s: EdState, event: "toggle" | "close") => previewDecision({ mine: mine(s), previewing: s.player.previewing, paused: s.player.paused, pending: s.preview.pending }, event);

/** What the zoomed view shows of the state. */
const zoomOf = (s: EdState, r: Ready): ZoomView => ({ cursorMs: r.cursorMs, zoomSec: s.zoomSec, playheadMs: headOf(s), viewMs: r.viewMs, selection: selectionOf(s, r) });

export const footOf = (s: EdState): FootState => {
  const r = readyOf(s);
  return { spec: r ? r.spec : null, profile: r ? r.profile : null, mode: keymapMode(s.keys) };
};

/** Whether the views' paint changed: the cursor, the view's centre, the zoom, the playhead, the selection or the grid under it. */
function painted(was: EdState, now: EdState): boolean {
  const [a, b] = [readyOf(was), readyOf(now)];
  if (!b) return false;
  return !a || a.cursorMs !== b.cursorMs || a.viewMs !== b.viewMs || a.timeline !== b.timeline || was.zoomSec !== now.zoomSec || headOf(was) !== headOf(now) || was.keys.selection !== now.keys.selection;
}

/** The foot's draw changed: the spectrum, the profile, or the keymap's mode. */
const footChanged = (was: EdState, now: EdState): boolean => {
  const [a, b] = [footOf(was), footOf(now)];
  return a.spec !== b.spec || a.profile !== b.profile || a.mode !== b.mode;
};

/** A step, with the paint when what it shows changed or the views were mounted anew, and the foot when what it shows changed (after the step's own effects: a mount comes first). */
function finish(was: EdState, step: Step<EdState, EdEffect>): Step<EdState, EdEffect> {
  const s = step.state;
  const r = readyOf(s);
  if (s.closed) return step;
  const extra: EdEffect[] = [];
  if (r && (painted(was, s) || step.effects.some((e) => e.type === "views"))) {
    const span = spanAt(r);
    extra.push({ type: "paint", strip: { head: fracOf(r.cursorMs, span), window: overviewRect(windowOf({ viewMs: r.viewMs, zoomSec: s.zoomSec }), span), selection: selectionOf(s, r) }, zoom: zoomOf(s, r) });
  }
  if (footChanged(was, s)) extra.push({ type: "foot", foot: footOf(s) });
  return extra.length ? { state: s, effects: [...step.effects, ...extra] } : step;
}

const none = (s: EdState): Step<EdState, EdEffect> => ({ state: s, effects: [] });
const withReady = (s: EdState, r: Ready): EdState => ({ ...s, load: r });

/** The cursor to `ms` by a move, a scroll or a drag: the view goes with it, and the editor's preview follows (seeks there). */
function moveTo(s: EdState, r: Ready, ms: number): Step<EdState, EdEffect> {
  return { state: withReady(s, { ...r, cursorMs: ms, viewMs: ms }), effects: mine(s) ? [{ type: "seek", ms }] : [] };
}

/** The cursor to `ms` by a jump: where it was is kept for ''. */
function jump(s: EdState, r: Ready, ms: number): Step<EdState, EdEffect> {
  const { cursorMs, back } = jumpTo(r.cursorMs, ms);
  return { state: withReady(s, { ...r, cursorMs, viewMs: cursorMs, back }), effects: mine(s) ? [{ type: "seek", ms: cursorMs }] : [] };
}

/** Start (or restart) the preview at the cursor, with the click when it is on: the editor's from now until the node says otherwise. */
const start = (s: EdState, r: Ready, space: boolean): Step<EdState, EdEffect> => ({ state: previewed(s, { own: "asked", pending: s.preview.pending || space }), effects: [{ type: "start", fromMs: r.cursorMs, click: s.click, space }] });

/** Send `edit` against what is shown now (the edit before it answered), or go on to the next when it is none. */
function send(s: EdState, r: Ready, edit: Edit, queued: readonly Edit[]): Step<EdState, EdEffect> {
  const req = editRequest(edit.effect, r.timeline, edit.at);
  if (!req) return next({ ...s, edits: { ...s.edits, inFlight: null, queued } });
  return { state: { ...s, edits: { ...s.edits, inFlight: edit, queued } }, effects: [{ type: "send", what: gridEditWhat(edit.effect), path: req.path, body: req.body, effect: edit.effect, theirs: theirsAt(edit.effect, r.timeline, edit.at) }] };
}

/**
 * The edit in flight is done: send the next one queued; after the last of a burst a preview that plays with the click on
 * starts again from the cursor (editorLogic restartAfterEdit), when one of them changed the grid.
 */
function next(s: EdState): Step<EdState, EdEffect> {
  const r = readyOf(s);
  const [first, ...rest] = s.edits.queued;
  if (first && r) return send(s, r, first, rest);
  const idle = { ...s, edits: { inFlight: null, queued: [], heard: false } };
  if (!s.edits.heard || !r || !restartAfterEdit({ click: s.click, mine: mine(s), previewing: s.player.previewing })) return none(idle);
  return start(idle, r, false);
}

/** Space: start, pause or resume the preview (editorLogic previewDecision). */
function space(s: EdState, r: Ready): Step<EdState, EdEffect> {
  const todo = decided(s, "toggle");
  if (todo === "start") return start(s, r, true);
  if (todo === "pause" || todo === "resume") return { state: previewed(s, { pending: true }), effects: [{ type: todo }] };
  return none(s);
}

/** Leave: the editor's own preview stops (never one started elsewhere), and the shell closes it. */
function leave(s: EdState, follow: boolean, hold: boolean): Step<EdState, EdEffect> {
  const stop = decided(s, "close") === "stop";
  return { state: { ...previewed(s, { own: "none" }), closed: true }, effects: [...(stop ? [{ type: "back" } as const] : []), { type: "close", follow, hold }] };
}

const zoomed = (s: EdState, steps: number): Step<EdState, EdEffect> => {
  const zoomSec = zoomBy(s.zoomSec, steps);
  return { state: { ...s, zoomSec }, effects: [{ type: "zoom", sec: zoomSec }] };
};

/** What a key's effect does (editorKeys.js editorKey). Motions, jumps, edits and the preview need the timeline. A held key repeats a move but says a miss once. */
function keyed(s: EdState, effect: KeyEffect, repeat: boolean): Step<EdState, EdEffect> {
  if (effect === "leave") return leave(s, true, true);
  if (effect === "zoom-in" || effect === "zoom-out") return zoomed(s, effect === "zoom-in" ? 1 : -1);
  if (effect === "like") return { state: s, effects: [{ type: "like" }] }; // the track's, with or without its timeline
  if (typeof effect === "object" && effect.refuse) return { state: s, effects: [{ type: "toast", text: effect.refuse }] }; // said with or without the timeline: never dropped
  if (typeof effect === "object" && effect.stepSize) return { state: s, effects: [{ type: "step", n: effect.stepSize }, { type: "toast", text: plural(effect.stepSize, "beat") + " a step" }] };
  const r = readyOf(s);
  if (!r || typeof effect !== "object" && effect !== "preview" && effect !== "click" && effect !== "cues-revert") return none(s); // select, help, consumed: the state says it
  if (effect === "preview") return space(s, r);
  // Going back to rekordbox's cues drops cue edits: asked first (the node's 422 says the same of a stale page).
  if (effect === "cues-revert") return { state: s, effects: [adopted(r.timeline) ? { type: "confirm", yes: { type: "do", effect: { cueEdit: "revert" } } } : { type: "toast", text: NOT_ADOPTED }] };
  if (effect === "click") {
    const out = toggleClick({ click: s.click, mine: mine(s), previewing: s.player.previewing, hasGrid: !!r.timeline.grid });
    if (out.refused) return { state: s, effects: [{ type: "toast", text: NO_GRID_FOR_CLICK }] };
    const clicked = { ...s, click: out.click };
    return out.restart ? start(clicked, r, false) : none(clicked);
  }
  if (effect.grid || effect.cue || effect.cueEdit || effect.sections) {
    const edit = { effect, at: r.cursorMs };
    return s.edits.inFlight ? none({ ...s, edits: { ...s.edits, queued: [...s.edits.queued, edit] } }) : send(s, r, edit, []);
  }
  if (effect.move) {
    const lines = motionStops(r.timeline, effect.move, spanAt(r));
    const to = motionTarget(lines, r.cursorMs, effect.dir, effect.n);
    if (to !== null) return (isJumpKind(effect.move) ? jump : moveTo)(s, r, to);
    return repeat ? none(s) : { state: s, effects: [{ type: "toast", text: motionMiss(r.timeline, effect.move, lines) }] };
  }
  if (effect.jump) {
    const to = jumpTarget(r.timeline.cues, r.back, effect.jump);
    return to !== null ? jump(s, r, to) : { state: s, effects: [{ type: "toast", text: effect.jump === "back" ? "Nowhere to jump back to" : "No hot cue " + effect.jump }] };
  }
  return none(s);
}

/** Ask for a frame unless one is asked for. */
const wake = (s: EdState): Step<EdState, EdEffect> => (s.waking ? none(s) : { state: { ...s, waking: true }, effects: [{ type: "wake" }] });

function step(s: EdState, a: EdAction): Step<EdState, EdEffect> {
  if (s.closed) return none(s);
  const r = readyOf(s);
  switch (a.type) {
    case "loaded": {
      // Every timeline carries your phrase starts: one without them can't be read, as one that is no JSON (never "no starts").
      if (!Array.isArray(a.data.sections)) return none({ ...s, load: "failed" });
      const ready: Ready = { timeline: a.data, spec: a.spec, profile: a.profile, cursorMs: 0, viewMs: 0, back: null };
      const next = { ...s, load: ready, keys: { ...s.keys, selection: selectionAnchor(s.keys.selection, a.data.grid) } };
      return { state: next, effects: [{ type: "views", ready, view: zoomOf(next, ready) }] };
    }
    case "failed":
      return none({ ...s, load: "failed" });
    case "key": {
      const out = editorKey(s.keys, { ...a.press, beat: r && beatAt(r.timeline.grid, r.cursorMs) });
      const keys = { ...s, keys: out.state };
      if (out.effect === "none") return none(keys); // not the editor's: its default stays
      const done = keyed(keys, out.effect, !!a.press.repeat);
      return { state: done.state, effects: [{ type: "taken" }, ...done.effects] };
    }
    case "close":
      return leave(s, a.follow, false);
    case "pick":
      return r ? jump(s, r, a.frac * spanAt(r)) : none(s);
    case "jump":
      return r ? jump(s, r, a.ms) : none(s);
    case "scroll":
      return r ? moveTo(s, r, a.ms) : none(s);
    case "tileFailed": {
      if (!r) return none(s);
      const ready = { ...r, spec: { error: a.error }, profile: null };
      return { state: withReady(s, ready), effects: [{ type: "views", ready, view: zoomOf(s, ready) }] };
    }
    case "profile": {
      const profile = r && pickedProfile(r.spec, a.id, r.profile);
      return !r || !profile ? none(s) : { state: withReady(s, { ...r, profile }), effects: [{ type: "profile", profile }] };
    }
    case "pinch": {
      const out = pinchStep(s.pinch, { type: "wheel", deltaY: a.deltaY, deltaMode: a.deltaMode, widthPx: a.widthPx });
      const pinched = { state: { ...s, pinch: out.state }, effects: [{ type: "pinchIdle" } as const] };
      if (!out.steps) return pinched;
      const z = zoomed(pinched.state, out.steps);
      return { state: z.state, effects: [...pinched.effects, ...z.effects] };
    }
    case "pinchIdle":
      return none({ ...s, pinch: pinchStep(s.pinch, { type: "idle" }).state });
    case "frame": {
      // The drawn playhead eases to the predicted one, and a playing preview leads the view; frames go on while it moves.
      const moved = s.smooth === null || a.target !== s.smooth.target;
      const smooth = smoothPlayhead(s.smooth, a.target, s.lastFrame === null ? 0 : a.t - s.lastFrame);
      const head = smooth && smooth.shown;
      const more = smooth !== null && (moved || Math.abs(smooth.shown - (a.target ?? 0)) > SETTLED_MS);
      const load = r ? { ...r, viewMs: followPlayhead(r.viewMs, head, head !== null && !a.paused) } : s.load;
      const next = { ...s, load, smooth, lastFrame: more ? a.t : null, waking: more };
      return { state: next, effects: more ? [{ type: "wake" }] : [] };
    }
    case "progress":
      return headOf(s) !== null || a.target !== null ? wake(s) : none(s); // nothing to draw when this track is not previewing
    case "player":
      // A preview the node said was ours that is no longer there (it ended by itself) is no longer the editor's.
      return wake(previewed({ ...s, player: a.player }, { own: s.preview.own === "ours" && !a.player.previewing ? "none" : s.preview.own }));
    case "started": {
      // Ours only while the node says it plays: refused, replaced or already over, a later stop is not ours to send.
      const ours = afterStart({ mine: mine(s), ok: a.ok, previewing: s.player.previewing });
      return none(previewed(s, { own: ours.mine ? "ours" : "none", pending: a.space ? false : s.preview.pending }));
    }
    case "paused": {
      const was = previewed(s, { pending: false });
      if (!r) return none(was);
      const { cursorMs, back } = afterPause({ cursorMs: r.cursorMs, back: r.back }, a.player, s.hash);
      return none(withReady(was, { ...r, cursorMs, back, viewMs: cursorMs })); // paused where the view was
    }
    case "resumed":
      return none(previewed(s, { pending: false }));
    case "sent": {
      const edit = s.edits.inFlight;
      if (!edit) return none(s);
      const shown = editShown(a.sent as Parameters<typeof editShown>[0]);
      const heard = s.edits.heard || (a.sent.ok && changesGrid(edit.effect)); // a hot cue changes nothing a click along the grid can hear
      const answered = { ...s, edits: { ...s.edits, heard } };
      if (shown.unreadable) {
        // An answer without the starts is no answer: said, nothing new shown, and the next edit goes from what shows.
        const after = next(answered);
        return { state: after.state, effects: [{ type: "toast", text: editUnreadable(edit.effect) }, ...after.effects] };
      }
      if (!r || shown.grid === undefined) return next(answered);
      // The cues moved with their beats (or a cue was set): the node resolves them, with the grid.
      const timeline = { ...r.timeline, grid: shown.grid, cues: shown.cues ?? [], cue_owner: shown.cue_owner, sections: shown.sections! }; // editShown read them
      const edited = { ...withReady(answered, { ...r, timeline }), keys: { ...s.keys, selection: selectionAnchor(s.keys.selection, shown.grid) } };
      const after = next(edited);
      return { state: after.state, effects: [{ type: "timeline", grid: timeline.grid, cues: timeline.cues, cue_owner: timeline.cue_owner, sections: timeline.sections }, ...after.effects] };
    }
    case "do":
      return keyed(s, a.effect, false);
  }
}

export const edUpdate = (s: EdState, a: EdAction): Step<EdState, EdEffect> => finish(s, step(s, a));

/* ------------------------------------------------------------ the views */

const v = viewsOf<EdAction>();

/** The status line: grid mode and a half-typed command (pendingText), then the selection. */
function statusText(s: EdState): string {
  const r = readyOf(s);
  const grid = r && r.timeline.grid;
  const selection = grid && selectionOf(s, r);
  return [pendingText(s.keys), grid && selection && selectionText(selection, grid)].filter(Boolean).join(" · ");
}

/** The head, the help and what the load says. */
export function edView(s: EdState): View<EdAction>[] {
  const r = readyOf(s);
  const span = r ? spanAt(r) : 0;
  return [
    v(
      "header",
      { class: "ed-head" },
      v("h2", {}, s.title),
      v("span", { class: "ed-time num", title: "Visible: + zooms in, - zooms out" }, s.zoomSec + " s"),
      v("span", { class: "ed-time num", title: "Bar.beat at the cursor, the grid's tempo and where it came from" }, r ? gridReadout(r.timeline, r.cursorMs) : ""),
      v("span", { class: "ed-time num", title: "c: the metronome, a click on every beat and a higher one on each bar's first, while listening" }, s.click ? "click on" : "click off"),
      v("span", { class: "ed-time num", title: "A count or ' waiting for its key, and the selection (v)" }, statusText(s)),
      v("span", { class: "ed-time num" }, r ? clockText(r.cursorMs, span) : ""),
      v("span", { class: "ed-time", title: "Whose the cues are: rekordbox's until you make them yours" }, r ? cueOwnerText(r.timeline) : ""),
      ...(r && adoptable(r.timeline) ? [v("button", { type: "button", class: "btn ghost", on: { click: { type: "do", effect: { cueEdit: "adopt" } } } }, `Make these cues yours (${ADOPT_KEY})`)] : []),
      ...(r && adopted(r.timeline) ? [v("button", { type: "button", class: "btn ghost", on: { click: { type: "do", effect: "cues-revert" } } }, `Back to rekordbox's cues (${REVERT_KEY})`)] : []),
      v("button", { type: "button", class: "btn ghost", on: { click: { type: "close", follow: true } } }, "Close (Esc)"),
    ),
    ...(s.keys.help ? [v("dl", { class: "ed-help" }, KEYMAP.flatMap((row) => [v("dt", {}, row.label ?? row.keys.join(" ")), v("dd", {}, row.text)]))] : []),
    ...(s.load === "loading" ? [v("span", { class: "kicker" }, "Loading")] : s.load === "failed" ? [v("span", { class: "kicker" }, "Timeline unavailable")] : []),
  ];
}

/* ------------------------------------------------------------ the foot: the waveform's row and the keymap */

export type FootAction = { readonly type: "show"; readonly foot: FootState } | { readonly type: "pick"; readonly id: string };
export type FootEffect = { readonly type: "pick"; readonly id: string };

export function footUpdate(s: FootState, a: FootAction): Step<FootState, FootEffect> {
  if (a.type === "pick") return { state: s, effects: [{ type: "pick", id: a.id }] };
  const f = a.foot;
  return { state: f.spec === s.spec && f.profile === s.profile && f.mode === s.mode ? s : f, effects: [] };
}

const fv = viewsOf<FootAction>();

/** The keymap of the keys' mode (editorKeys.js keymapOf), from the same KEYMAP as the help. */
function keymapView(shown: KeyMode): View<FootAction> {
  const { mode, groups } = keymapOfMode(shown);
  return fv(
    "div",
    { class: "ed-keymap", role: "group", "aria-labelledby": "ed-km-title", "data-mode": mode },
    fv("span", { class: "ed-km-title", id: "ed-km-title" }, "Keymap"),
    groups.map((g, i) => fv("div", { key: g.name + i, class: "ed-km" }, fv("span", { class: "ed-km-name" }, g.name), g.items.map((it) => fv("span", { class: "ed-km-key" }, fv("kbd", {}, it.keys), " " + it.label)))),
  );
}

/** Under the views: the profile select and colour legend of a waveform, or what is the matter with it; then the keymap. */
export function footView(s: FootState): View<FootAction>[] {
  return [...(s.spec ? waveformRow<FootAction>(s.spec, s.profile, (id) => ({ type: "pick", id }), { legend: true }) : []), keymapView(s.mode)];
}

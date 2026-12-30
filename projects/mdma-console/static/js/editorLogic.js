// @ts-check
// The beat grid editor's scrolling view as pure rules (ADR-067 section 2, ADR-040 section 4): which window the
// cursor shows, which zoom steps there are, which waveform pages and which lines and cues fall in the window and
// where, and where the overview marks it. No page, no network, no timers; zoomedView.ts draws what `sceneOf` places.
// The node says where every line and cue is (the lists of the timeline); this only chooses which to show.
//
// The view is centred on the cursor, or on the preview playhead while one plays (windowOf; the playhead is
// smoothPlayhead's, so it moves smoothly and the track scrolls continuously): the window is `zoom` seconds wide
// with that time at its centre, and may reach
// before the start or past the end of the track (nothing is drawn there). x is in device pixels along the view.
import { failure, UNREADABLE } from "./errors.js";
import { bpmText } from "./format.js";
import { NO_GRID, hotCueMs, isPreviewOf } from "./logic.js";
import { cueOnTop, cueText, isLoop, isMemoryCue } from "./waveformDraw.js";
import { wheelPx } from "./wheel.js";
import { slotIndex } from "./transportKeys.js";

/**
 * @typedef {{ fromMs: number, toMs: number }} Window the span of track time the view shows
 * @typedef {Pick<import("../../types/api.d.ts").ApiGrid, "beats_ms" | "bars_ms" | "phrases_ms">} GridLines the lists of a timeline's grid
 * @typedef {"phrase" | "bar" | "beat"} LineKind
 * @typedef {import("../../types/api.d.ts").ApiCue} Cue
 */

/**
 * Where the preview's playhead is in track `hash`: `posMs` while that track is the one previewing, else null (the
 * cursor is not a playhead: without a preview there is none). `posMs` is null while the node has not said where the
 * preview is (player.js position().at): then there is no playhead either, and nothing leads the view.
 * @param {{ now?: string | null, preview?: unknown } | null | undefined} player
 * @param {string} hash
 * @param {number | null} posMs
 */
export const playheadMs = (player, hash, posMs) => (isPreviewOf(hash, player) ? posMs : null);

/** A difference between the drawn playhead and the predicted position this big (ms) is a seek, a restart or a stop: the drawn one snaps. */
export const SNAP_MS = 400;
/** The time constant (ms) in which a small drift between the drawn playhead and the predicted position closes. */
export const SMOOTH_TAU_MS = 150;

/**
 * The playhead to draw this frame. The position itself is predicted by player.js's node clock (the last position the
 * node reported and when it arrived, run on from there, logic.js clockMs); `target` is that prediction now (null: no
 * preview, nothing is drawn, the result is null). `prev` is what this returned the frame before ({ shown, target }, null
 * before the first frame). No rate is needed: of the target's own motion since the last frame only what a clock running
 * at the playback rate would have made (at most `dtMs`, never backwards) is followed at once; the rest is a correction
 * (a new node position) or a stop, and shows as an error between the drawn head and the target that closes within
 * SMOOTH_TAU_MS, so a new node position never makes a visible jump and a frozen target stops the head on it. An error
 * over SNAP_MS (a seek, a restart) snaps. No clock inside: the caller passes the time that passed.
 * @param {{ shown: number, target: number } | null} prev
 * @param {number | null} target
 * @param {number} dtMs
 * @returns {{ shown: number, target: number } | null}
 */
export function smoothPlayhead(prev, target, dtMs) {
  if (target === null) return null;
  if (prev === null) return { shown: target, target };
  const dt = Math.max(0, dtMs);
  const advanced = prev.shown + Math.min(dt, Math.max(0, target - prev.target));
  const error = advanced - target;
  return { shown: Math.abs(error) > SNAP_MS ? target : target + error * Math.max(0, 1 - dt / SMOOTH_TAU_MS), target };
}

/**
 * What the editor does about its preview on Space ("toggle") or when it closes ("close"): "start", "pause",
 * "resume", "stop" or "none". `mine`: the editor sent a start and no stop since (true before the node has
 * answered); `previewing`: the node says this track is the preview; `paused`: the node says it is paused;
 * `pending`: a Space request (start, pause or resume) is still out. Space does nothing while one is (a quick
 * second Space must not decide from what the node has not yet said); else it pauses a preview that plays
 * (afterPause moves the cursor where it paused), resumes one that is paused and starts when nothing previews.
 * A preview started from a list is paused by the deliberate Space too. Closing stops only `mine`: the editor
 * never touches playback but by Space, so a preview the user started elsewhere plays on.
 * @param {{ mine: boolean, previewing: boolean, paused: boolean, pending: boolean }} state
 * @param {"toggle" | "close"} event
 * @returns {"start" | "pause" | "resume" | "stop" | "none"}
 */
export function previewDecision({ mine, previewing, paused, pending }, event) {
  if (event === "close") return mine ? "stop" : "none";
  if (pending) return "none";
  if (previewing) return paused ? "resume" : "pause";
  return "start";
}

/**
 * The cursor and the place `''` returns to after a pause was answered: the cursor moves to where the node says
 * the preview paused (a jump, so the cursor's old place is kept) only when that answer (`player`, the store's own
 * state and position, not the derived clock) says this track's preview is paused at a position of this track.
 * An answer that still plays (the pause was replaced by a newer request, or refused) changes nothing.
 * @param {{ cursorMs: number, back: number | null }} at
 * @param {{ state?: string, now?: string | null, preview?: unknown, position?: { hash?: string | null, position_ms: number } | null }} player
 * @param {string} hash
 */
export function afterPause(at, player, hash) {
  const position = player.position;
  if (player.state !== "paused" || !isPreviewOf(hash, player) || !position || position.hash !== hash) return at;
  return jumpTo(at.cursorMs, position.position_ms);
}

/**
 * The editor's intent once its start request is answered (`ok`: false when refused; `previewing`: the node says
 * this track is the preview now). The preview is the editor's only while it plays: accepted but already gone or
 * replaced, it is not ours to stop later. A start stopped before the answer (`mine` already false) stays so.
 * @param {{ mine: boolean, ok: boolean, previewing: boolean }} state
 * @returns {{ mine: boolean, confirmed: boolean }}
 */
export function afterStart({ mine, ok, previewing }) {
  const ours = mine && ok !== false && previewing;
  return { mine: ours, confirmed: ours };
}

/**
 * What `c` does: flip the metronome, and restart the preview when one plays (`mine` or `previewing`, as for Space)
 * so it is heard with or without the click from the cursor on. With none playing only the setting changes: the click
 * is in the next preview Space starts. The click is never sent to anything but a preview. Turning it on for a
 * track with no beat grid (`hasGrid` false) is refused up front: nothing changes, so no setting is left that would
 * make every Space fail. Turning it off is always allowed.
 * @param {{ click: boolean, mine: boolean, previewing: boolean, hasGrid: boolean }} state
 * @returns {{ click: boolean, restart: boolean, refused: boolean }}
 */
export function toggleClick({ click, mine, previewing, hasGrid }) {
  if (!click && !hasGrid) return { click: false, restart: false, refused: true };
  return { click: !click, restart: mine || previewing, refused: false };
}

/** What the editor says when `c` is pressed on a track with no beat grid. */
export const NO_GRID_FOR_CLICK = "No beat grid to click along with";

/** The zoom steps: seconds visible, tightest first. */
export const ZOOMS = [4, 8, 16, 32, 64];
export const DEFAULT_ZOOM = 16;

/** Beat or bar lines closer than this (css px) are not drawn at all. A display rule only: the grid still has every beat. */
export const MIN_BEAT_GAP_PX = 6;

/** The lines of a track without a beat grid: none. */
export const NO_LINES = /** @type {GridLines} */ ({ beats_ms: [], bars_ms: [], phrases_ms: [] });

/** The lines of a timeline body: its grid's, none without a grid. @param {{ grid: GridLines | null }} data */
export const gridLines = (data) => data.grid || NO_LINES;

/**
 * The zoom `dir` steps in (positive, fewer seconds) or out (negative, more), kept within ZOOMS. A zoom that is not a step
 * counts as the nearest one.
 * @param {number} zoom
 * @param {number} dir a whole number of steps: 1 or -1 for + and -, more for a wide pinch
 */
export function zoomBy(zoom, dir) {
  const nearest = ZOOMS.reduce((best, z) => (Math.abs(z - zoom) < Math.abs(best - zoom) ? z : best));
  const at = ZOOMS.indexOf(nearest) - dir;
  return ZOOMS[Math.min(ZOOMS.length - 1, Math.max(0, at))];
}

/** How long (ms) the wheel must be quiet for a scroll to be over: the next event starts from what the view shows again. */
export const WHEEL_IDLE_MS = 150;

/** No wheel gesture going on. @type {{ ms: number | null }} */
export const NO_WHEEL = { ms: null };

/**
 * The wheel gesture as a reducer, like grabStep: events come faster than the node answers a seek, so the playhead the view is
 * centred on is stale for most of them. The first event of a gesture takes its `baseMs` (the view's centre); the ones after it add
 * up from where the gesture has got to (`scrubTo`); "idle" ends it.
 * @param {{ ms: number | null }} state
 * @param {{ type: "wheel", deltaX: number, deltaY: number, deltaMode: number, baseMs: number, zoomSec: number, widthPx: number, durationMs: number } | { type: "idle" }} event
 * @returns {{ state: { ms: number | null }, scrubTo?: number }}
 */
export function wheelStep(state, event) {
  if (event.type === "idle") return { state: NO_WHEEL };
  const ms = wheelTarget(event, state.ms ?? event.baseMs, event.zoomSec, event.widthPx, event.durationMs);
  return { state: { ms }, scrubTo: ms };
}

/**
 * Where the cursor goes when the wheel or trackpad scrolls: `cursorMs` moved by the scroll's pixels at the zoom (a view
 * `widthPx` wide shows `zoomSec` seconds), within the track. Vertical and horizontal deltas both scroll time (the larger
 * axis counts, so a diagonal swipe does not add up; Shift+wheel arrives as a horizontal delta); a line delta counts
 * wheel.js `WHEEL_LINE_PX` and a page delta the view's width (wheelPx). No snapping: it is a scroll, not a beat step.
 * @param {{ deltaX: number, deltaY: number, deltaMode: number }} wheel @param {number} cursorMs @param {number} zoomSec @param {number} widthPx @param {number} durationMs
 */
export const wheelTarget = (wheel, cursorMs, zoomSec, widthPx, durationMs) => scrubTarget(cursorMs, wheelPx(wheel, widthPx), zoomSec, widthPx, durationMs);

/**
 * How far (css px of Ctrl+wheel) a pinch goes for one zoom step. A trackpad pinch arrives as a Ctrl+wheel whose deltaY is about
 * -100 ln(scale) in Chromium, so a doubling (one step of ZOOMS) is about 70; a mouse's Ctrl+wheel notch (about 100) is one step.
 */
export const PINCH_STEP_PX = 70;

/** No pinch going on. @type {{ px: number }} */
export const NO_PINCH = { px: 0 };

/**
 * A trackpad pinch (or Ctrl+wheel) inside the editor as a reducer: the zoom steps it makes (`steps`, positive in, negative out, 0 none).
 * Spreading the fingers (deltaY below 0) zooms in. Small deltas add up to PINCH_STEP_PX a step; turning back drops what was
 * gathered the other way, and "idle" (the wheel quiet for WHEEL_IDLE_MS) ends the gesture.
 * @param {{ px: number }} state
 * @param {{ type: "wheel", deltaY: number, deltaMode: number, widthPx: number } | { type: "idle" }} event
 * @returns {{ state: { px: number }, steps: number }}
 */
export function pinchStep(state, event) {
  if (event.type === "idle") return { state: NO_PINCH, steps: 0 };
  const inward = -wheelPx({ deltaX: 0, deltaY: event.deltaY, deltaMode: event.deltaMode }, event.widthPx);
  if (!inward) return { state, steps: 0 };
  const px = (Math.sign(inward) === Math.sign(state.px) ? state.px : 0) + inward;
  const steps = Math.trunc(px / PINCH_STEP_PX);
  return { state: { px: px - steps * PINCH_STEP_PX }, steps };
}

/**
 * `cursorMs` moved `px` css px later (earlier when negative) in a view `widthPx` wide showing `zoomSec` seconds, within the
 * track: the one conversion of the wheel and of a drag (which passes the pointer's -dx: dragging left slides the track left, later in time).
 * @param {number} cursorMs @param {number} px @param {number} zoomSec @param {number} widthPx @param {number} durationMs
 */
function scrubTarget(cursorMs, px, zoomSec, widthPx, durationMs) {
  if (!(widthPx > 0)) return cursorMs;
  return Math.min(durationMs, Math.max(0, cursorMs + (px * zoomSec * 1000) / widthPx));
}

/** How far (css px) a pointer must move from where it went down before it is a drag and not a click. */
export const DRAG_PX = 4;

/** Whether a pointer that went down `dx` px (horizontally) from where it is now is dragging: a click moves less than DRAG_PX. @param {number} dx */
export const isDrag = (dx) => Math.abs(dx) >= DRAG_PX;

/**
 * Where a drag of `dx` css px (the pointer's move since it went down, right positive) takes the view that was centred on `startMs`:
 * the track slides with the pointer, so dragging left goes later in time.
 * @param {number} startMs @param {number} dx @param {number} zoomSec @param {number} widthPx @param {number} durationMs
 */
export const dragTarget = (startMs, dx, zoomSec, widthPx, durationMs) => scrubTarget(startMs, -dx, zoomSec, widthPx, durationMs);

/**
 * @typedef {{ down: boolean, x: number, baseMs: number, dragging: boolean, dragged: boolean }} Grab
 * @typedef {{ type: "down", x: number, baseMs: number } | { type: "move", x: number, zoomSec: number, widthPx: number, durationMs: number } | { type: "up" } | { type: "cancel" } | { type: "click", ms: number }} GrabEvent
 */

/** A pointer that is not down and owes no click. @type {Grab} */
export const NO_GRAB = { down: false, x: 0, baseMs: 0, dragging: false, dragged: false };

/**
 * The gesture on the zoomed view as one reducer: a pointer goes down (`baseMs`: the time at the view's centre then, what you
 * see: the playhead while one plays), moves (past DRAG_PX it is a drag, and `scrubTo` is where the cursor goes), goes up or is
 * cancelled, and a click may follow. The click that ends a drag picks nothing; a click after no drag picks its time (`pick`).
 * Every pointerdown and every cancel start over, so a drag whose click never came (or a cancelled one) never swallows a later click.
 * @param {Grab} state @param {GrabEvent} event
 * @returns {{ state: Grab, scrubTo?: number, pick?: number }}
 */
export function grabStep(state, event) {
  switch (event.type) {
    case "down":
      return { state: { down: true, x: event.x, baseMs: event.baseMs, dragging: false, dragged: false } };
    case "move": {
      if (!state.down) return { state };
      const dx = event.x - state.x;
      if (!state.dragging && !isDrag(dx)) return { state };
      return { state: { ...state, dragging: true, dragged: true }, scrubTo: dragTarget(state.baseMs, dx, event.zoomSec, event.widthPx, event.durationMs) };
    }
    case "up":
      return { state: { ...state, down: false, dragging: false } };
    case "cancel":
      return { state: NO_GRAB };
    case "click":
      return state.dragged ? { state: NO_GRAB } : { state: NO_GRAB, pick: event.ms };
  }
}

/** The window of `zoomSec` seconds with the cursor at its centre. @param {number} cursorMs @param {number} zoomSec @returns {Window} */
export const viewWindow = (cursorMs, zoomSec) => ({ fromMs: cursorMs - zoomSec * 500, toMs: cursorMs + zoomSec * 500 });

/**
 * The window the scrolling view shows: centred on `viewMs`, the one centre of the scrolling view, the overview's box and the
 * next scroll gesture. Readers never choose between sources; the writers keep it (editorApp.ts: a scroll, a drag, a cursor move or
 * jump sets it, and followPlayhead while a preview plays). The cursor is drawn where it is, in the window or not.
 * @param {{ viewMs: number, zoomSec: number }} view
 * @returns {Window}
 */
export const windowOf = ({ viewMs, zoomSec }) => viewWindow(viewMs, zoomSec);

/**
 * The view's centre after the playhead moved: the playhead while a preview plays (the track scrolls under it, continuously),
 * else unchanged. A paused or stopped preview never writes it, so a scroll is not undone by a seek that lands late.
 * @param {number} viewMs @param {number | null | undefined} headMs @param {boolean} playing
 * @returns {number}
 */
export const followPlayhead = (viewMs, headMs, playing) => (playing && headMs != null ? headMs : viewMs);

/** Where `ms` is along a view `widthPx` wide showing `win`. @param {number} ms @param {Window} win @param {number} widthPx */
export const xOf = (ms, win, widthPx) => ((ms - win.fromMs) / (win.toMs - win.fromMs)) * widthPx;

/** The track time (ms) under `x` in the view, within the track: where a click moves the cursor. @param {number} x @param {Window} win @param {number} widthPx @param {number} durationMs */
export const msAt = (x, win, widthPx, durationMs) => Math.min(Math.max(0, durationMs), Math.max(0, win.fromMs + (x / widthPx) * (win.toMs - win.fromMs)));

/**
 * The overview's marking of the window ({ from_ms, to_ms } of overview paint), kept within the track.
 * @param {Window} win
 * @param {number} durationMs
 */
export const overviewRect = (win, durationMs) => ({ from_ms: Math.max(0, win.fromMs), to_ms: Math.min(durationMs, win.toMs) });


/** The memory cues' and memory loops' times (a loop without a pad), in time order: the ones a CDJ's memory prev/next walks (hot cues and hot loops are not). @param {Cue[]} cues */
export const memoryCues = (cues) => cues.filter(isMemoryCue).map((c) => c.at_ms).sort((a, b) => a - b);

const LINE_LISTS = /** @type {const} */ ({ beat: "beats_ms", bar: "bars_ms", phrase: "phrases_ms" });

/** The sorted times a motion of `kind` ("beat", "bar", "phrase", "memory") walks along: a grid's lines or the memory cues. @param {{ grid: GridLines | null, cues: Cue[] }} data @param {"beat" | "bar" | "phrase" | "memory"} kind */
export const motionLines = (data, kind) => (kind === "memory" ? memoryCues(data.cues) : gridLines(data)[LINE_LISTS[kind]]);

/**
 * The stops a motion of `kind` walks in a track of `endMs`: its lines (motionLines), and for a step along the grid
 * also the start of the track (0, unless a line is there already), so back with no line before always reaches 0:00
 * wherever the first beat, bar or phrase is (Joakim, Ludwig 1779), as the deck's steps do (logic.js markTarget, the
 * node's beat steps). For beats also the end, as the deck's beat steps clamp to it; a bar or phrase step past the
 * last line stays, as the deck's does. Memory cues are jumps to cues: only the cues. No lines, no stops (motionMiss
 * says why).
 * @param {{ grid: GridLines | null, cues: Cue[] }} data @param {"beat" | "bar" | "phrase" | "memory"} kind @param {number} endMs
 */
export function motionStops(data, kind, endMs) {
  const lines = motionLines(data, kind);
  if (isJumpKind(kind) || !lines.length) return lines;
  const stops = lines[0] > 0 ? [0, ...lines] : lines;
  return kind === "beat" && endMs > stops[stops.length - 1] ? [...stops, endMs] : stops;
}

/**
 * What a motion that found no target says: "No more that way" when there are lines (the cursor is at the end),
 * else why there are none. @param {{ grid: GridLines | null }} data @param {"beat" | "bar" | "phrase" | "memory"} kind @param {number[]} lines
 */
export function motionMiss(data, kind, lines) {
  if (lines.length) return "No more that way";
  if (kind === "memory") return "No memory cues";
  return data.grid ? "No " + kind + "s in this grid" : NO_GRID;
}

/** Whether a motion of `kind` is a jump '' can return from: memory cues are (like vim's }), the grid's steps are not. @param {string} kind */
export const isJumpKind = (kind) => kind === "memory";

/**
 * A jump from `cursorMs` to `to`: the cursor is at `to` and `back` is where it came from, what '' returns to. A
 * stack of one: jumping back is itself a jump, so '' toggles between the two places.
 * @param {number} cursorMs
 * @param {number} to
 */
export const jumpTo = (cursorMs, to) => ({ cursorMs: to, back: cursorMs });

/**
 * Where a jump goes: hot cue "A" to "H", or "back" to `back` (null before any jump). Null when there is no such place.
 * @param {Cue[]} cues
 * @param {number | null} back
 * @param {string} jump
 */
export const jumpTarget = (cues, back, jump) => (jump === "back" ? back : hotCueMs(cues, slotIndex(jump)));

/**
 * The fixed time pages the window touches within the track, as wide as the view (the window's width): page p is
 * [p * width, (p + 1) * width), at `x` along the view. A scroll only changes x, and moves into the next page one
 * at a time. The width is whole ms, so a cursor between ms does not move the page boundaries.
 * @param {Window} win
 * @param {number} widthPx
 * @param {number} durationMs
 * @returns {{ startSec: number, endSec: number, x: number }[]}
 */
export function pagesOf(win, widthPx, durationMs) {
  const pageMs = Math.round(win.toMs - win.fromMs);
  const from = Math.max(0, win.fromMs);
  const to = Math.min(durationMs, win.toMs);
  if (!(to > from)) return [];
  const first = Math.floor(from / pageMs);
  const last = Math.ceil(to / pageMs) - 1;
  const scroll = scrollOf(win, widthPx);
  return Array.from({ length: last - first + 1 }, (_, i) => {
    const p = first + i;
    return { startSec: (p * pageMs) / 1000, endSec: ((p + 1) * pageMs) / 1000, x: scroll.snapped(p * pageMs) };
  });
}

/**
 * Where times fall along the view for a window, with the scroll snapped to whole device px once: `origin` is the only
 * rounding of the scroll, and every element is placed relative to it. `at(ms)` is exact (what a line, the cursor or a
 * cue is drawn from; paintScroll snaps each by its own centre), `snapped(ms)` is whole px (a page is a bitmap: it is
 * blitted on a pixel). As the view scrolls, everything then moves together: a line never changes its distance to
 * a page or to another line by a pixel.
 * @param {Window} win @param {number} widthPx
 */
export function scrollOf(win, widthPx) {
  const perMs = widthPx / (win.toMs - win.fromMs);
  const origin = Math.round(win.fromMs * perMs);
  return { at: (/** @type {number} */ ms) => ms * perMs - origin, snapped: (/** @type {number} */ ms) => Math.round(ms * perMs) - origin };
}

/**
 * The pages just before the first and just after the last of `pages` that lie within the track: the ones a scroll
 * reaches next, to have ready before it does.
 * @param {{ startSec: number, endSec: number }[]} pages as pagesOf gives them
 * @param {number} durationMs
 * @returns {{ startSec: number, endSec: number }[]}
 */
export function neighbourPages(pages, durationMs) {
  if (!pages.length) return [];
  const [first, last] = [pages[0], pages[pages.length - 1]];
  const width = first.endSec - first.startSec;
  return [
    ...(first.startSec > 0 ? [{ startSec: first.startSec - width, endSec: first.startSec }] : []),
    ...(last.endSec * 1000 < durationMs ? [{ startSec: last.endSec, endSec: last.endSec + width }] : []),
  ];
}

/**
 * The lines in the window, each time once at its strongest kind (phrase over bar over beat), in time order. A
 * kind is drawn whole or not at all: when its closest two lines in the whole grid (not just the window: whole-ms
 * rounding makes gaps alternate, and a per-window verdict would flip while scrolling) are nearer than `minGapPx`
 * the whole kind is dropped (bars, then beats; phrases always stay), because a grid with some beats missing looks
 * like another tempo. `widthPx` and `minGapPx` are in the same unit (css px).
 * @param {GridLines} grid
 * @param {Window} win
 * @param {number} widthPx
 * @param {number} [minGapPx]
 * @returns {{ ms: number, kind: LineKind }[]}
 */
export function visibleLines(grid, win, widthPx, minGapPx = MIN_BEAT_GAP_PX) {
  const within = (/** @type {number[]} */ list) => list.filter((ms) => ms >= win.fromMs && ms <= win.toMs);
  const minGapMs = (minGapPx * (win.toMs - win.fromMs)) / widthPx;
  const roomy = (/** @type {number[]} */ list) => list.every((ms, i) => i === 0 || ms - list[i - 1] >= minGapMs); // the node's lists are in time order
  /** @type {{ ms: number, kind: LineKind }[]} */
  const lines = [];
  const seen = new Set();
  /** @param {number[]} list @param {LineKind} kind */
  const add = (list, kind) => {
    for (const ms of list) {
      if (seen.has(ms)) continue; // a phrase start is also a bar and a beat: drawn once, as the phrase
      seen.add(ms);
      lines.push({ ms, kind });
    }
  };
  add(within(grid.phrases_ms), "phrase");
  if (roomy(grid.bars_ms)) add(within(grid.bars_ms), "bar");
  if (roomy(grid.beats_ms)) add(within(grid.beats_ms), "beat");
  return lines.sort((a, b) => a.ms - b.ms);
}

/** The exact x (see scrollOf) of a time that is in the window, else null (also for no time). @param {number | null | undefined} ms @param {Window} win @param {{ at: (ms: number) => number }} scroll */
const placed = (ms, win, scroll) => (typeof ms === "number" && ms >= win.fromMs && ms <= win.toMs ? { x: scroll.at(ms) } : null);

/** The exact x and end x (see scrollOf) of a span that reaches into the window, cut to it; else null. @param {number} fromMs @param {number} toMs @param {Window} win @param {{ at: (ms: number) => number }} scroll */
const spanPlaced = (fromMs, toMs, win, scroll) => (toMs >= win.fromMs && fromMs <= win.toMs ? { x: scroll.at(Math.max(fromMs, win.fromMs)), endX: scroll.at(Math.min(toMs, win.toMs)) } : null);

/**
 * Where the cursor is in the grid, as "bar.beat" (bar 1 beat 1 is the grid's beat 1): the beat it is in, counted
 * from the node's own lines (`beats_ms`; `first_beat_number` is the musical number of the first of them counted
 * from beat 1, whatever the anchor), wrapping every `beats_per_bar`. No beat arithmetic here: the node says where
 * every beat is. Before beat 1 the beats count back: the beat before 1.1 is 0.4 (in 4/4), and bars before that are
 * negative. Null when the node gave no lines.
 * @param {number} cursorMs
 * @param {Pick<import("../../types/api.d.ts").ApiGrid, "beats_ms" | "first_beat_number" | "beats_per_bar">} grid
 * @returns {string | null}
 */
export function barBeat(cursorMs, { beats_ms: beats, first_beat_number: first, beats_per_bar: perBar }) {
  if (first === null || !beats.length) return null;
  const beat = beats.filter((ms) => ms <= cursorMs).length - 1 + first;
  return Math.floor(beat / perBar) + 1 + "." + ((((beat % perBar) + perBar) % perBar) + 1);
}

/**
 * The cursor's beat: the beat (ms) of the grid shown nearest `ms`, as the node places a cue (`nearest_beat_index`). Null
 * without a grid or beats. What a selection's ends are, and what v anchors.
 * @param {Pick<import("../../types/api.d.ts").ApiGrid, "beats_ms"> | null} grid @param {number} ms
 * @returns {number | null}
 */
export function beatAt(grid, ms) {
  const beats = grid ? grid.beats_ms : [];
  let best = null;
  for (const b of beats) if (best === null || Math.abs(b - ms) < Math.abs(best - ms)) best = b;
  return best;
}

/**
 * A selection's span: from its anchor beat to the cursor's beat, either way round (both ms, as beatAt gives them).
 * @param {number} anchorMs @param {number} beatMs
 * @returns {{ fromMs: number, toMs: number }}
 */
export const selectionSpan = (anchorMs, beatMs) => ({ fromMs: Math.min(anchorMs, beatMs), toMs: Math.max(anchorMs, beatMs) });

/**
 * The span shown for a selection with the cursor at `cursorMs`: its anchor to the cursor's beat (beatAt); null without a selection or a grid.
 * @param {{ anchorMs: number } | null} selection @param {Pick<import("../../types/api.d.ts").ApiGrid, "beats_ms"> | null} grid @param {number} cursorMs
 */
export function selectedSpan(selection, grid, cursorMs) {
  const beat = selection && beatAt(grid, cursorMs);
  return beat === null ? null : selectionSpan(/** @type {{ anchorMs: number }} */ (selection).anchorMs, beat);
}

/**
 * What the status line says of a selection: its beats (the grid's beats from its start up to its end), and its bars when
 * they are whole: "SEL 16 beats (4 bars)".
 * @param {{ fromMs: number, toMs: number }} span @param {Pick<import("../../types/api.d.ts").ApiGrid, "beats_ms" | "beats_per_bar">} grid
 */
export function selectionText({ fromMs, toMs }, grid) {
  const n = grid.beats_ms.filter((b) => b >= fromMs && b < toMs).length;
  const bars = n / grid.beats_per_bar;
  return `SEL ${n} beat${n === 1 ? "" : "s"}` + (n && Number.isInteger(bars) ? ` (${bars} bar${bars === 1 ? "" : "s"})` : "");
}

/**
 * The selection once a grid edit has drawn another grid: its anchor on the nearest beat of the grid shown (a nudge moved the beats
 * under it), none when there is no grid left to select on.
 * @param {{ anchorMs: number } | null} selection @param {Pick<import("../../types/api.d.ts").ApiGrid, "beats_ms"> | null} grid
 */
export function selectionAnchor(selection, grid) {
  const anchorMs = selection && beatAt(grid, selection.anchorMs);
  return anchorMs === null ? null : { anchorMs };
}

/** What the grid's `source` says in the readout. @type {Record<import("../../types/api.d.ts").ApiGridSource, string>} */
const SOURCE_TEXT = { rekordbox_stick: "rekordbox stick", rekordbox_xml: "rekordbox xml", unknown: "imported" };

/** What the readout says of where a grid came from: the user's own edit, else the import's source. @param {import("../../types/api.d.ts").ApiGrid} grid */
const originText = (grid) => (grid.by === "user" ? "edited in MDMA" : SOURCE_TEXT[grid.source]);

/**
 * The status line of the grid inspector: "17.1 · 128.00 BPM · rekordbox stick" at the cursor (no bar.beat when the
 * node gave none), or why there is no grid. @param {{ grid: import("../../types/api.d.ts").ApiGrid | null }} data @param {number} cursorMs
 */
export const gridReadout = ({ grid }, cursorMs) => (grid ? [barBeat(cursorMs, grid), bpmText(grid, " BPM", 2), originText(grid)].filter(Boolean).join(" · ") : NO_GRID);

/**
 * The body of `POST /api/tracks/{hash}/grid` for a grid-mode key effect (`{ grid: "nudge", dir, n, step }`,
 * `{ grid: "bar" }`, `{ grid: "phrase" }`, `{ grid: "revert" }`, `{ grid: "undo" }` or `{ grid: "redo" }`): the op (in ms for a nudge: `dir * n * step`,
 * at the cursor `cursorMs` for a bar or phrase start: the node finds the beat), and `expect`, the lattice of the grid on screen (the node refuses with 409
 * when that is no longer the grid shown). An undo or a redo is computed from the grid and the cues, so it also says `seen`, the cues on screen, echoed as they
 * are (409 when they are no longer what shows, the grid checked first), and `sections`, the beats and types of your phrase
 * starts on screen (#305 S1: the history holds pushes too). Null when the effect is no grid edit.
 * @param {any} effect @param {import("../../types/api.d.ts").ApiGrid | null} grid @param {number} cursorMs @param {import("../../types/api.d.ts").ApiCue[]} cues
 * @param {readonly import("../../types/api.d.ts").ApiSection[]} sections required: a missing list is never read as no starts
 */
export function gridEdit(effect, grid, cursorMs, cues, sections) {
  const expect = expectOf(grid);
  if (effect?.grid === "nudge") return { op: "nudge", ms: effect.dir * effect.n * effect.step, expect }; // the key's step (1 or 10 ms) times the count
  if (effect?.grid === "bar" || effect?.grid === "phrase") return { op: effect.grid, at_ms: Math.round(cursorMs), expect };
  if (effect?.grid === "revert") return { op: effect.grid, expect };
  if (effect?.grid === "undo" || effect?.grid === "redo") return { op: effect.grid, expect, seen: cues, sections: sectionsSeen(sections) }; // the node reads its own history
  return null;
}

/**
 * The grid on screen as an edit names it (`expect`): the exact tempo and anchor (ADR-069) always ride along, so a fine
 * grid compares exactly. Null without a grid. @param {import("../../types/api.d.ts").ApiGrid | null} grid
 */
const expectOf = (grid) => grid && { first_beat_ms: grid.first_beat_ms, bpm_hundredths: grid.bpm_hundredths, nano_bpm: grid.nano_bpm, first_beat_ns: grid.first_beat_ns, beats_per_bar: grid.beats_per_bar, beat_one: grid.beat_one };

/**
 * Your phrase starts on screen as an edit echoes them (#305 S1): their beats and types, which the node compares (409
 * `sections_changed` when a start moved or was retyped elsewhere). An empty list is no starts.
 * @param {readonly import("../../types/api.d.ts").ApiSection[]} sections @returns {import("../../types/api.d.ts").ApiSectionSeen[]}
 */
const sectionsSeen = (sections) => sections.map((s) => ({ beat: s.beat, kind: s.kind }));

/**
 * The phrase types (#305 S1, Ludwig 1854): the letter that follows p (editorKeys), the type the node keeps and its
 * name, in the help and on the phrase's tint. Each has its colour as a theme token, `--phrase-<kind>` (app.css).
 * @type {readonly { key: string, kind: import("../../types/api.d.ts").ApiSectionKind, name: string }[]}
 */
export const PHRASE_KINDS = [
  { key: "i", kind: "intro", name: "Intro" },
  { key: "u", kind: "buildup", name: "Buildup" },
  { key: "k", kind: "breakdown", name: "Breakdown" },
  { key: "d", kind: "drop", name: "Drop" },
  { key: "m", kind: "main", name: "Main" },
  { key: "b", kind: "break", name: "Break" },
  { key: "o", kind: "outro", name: "Outro" },
];
/** The name of a phrase type ("Drop"). @param {string} kind */
const kindName = (kind) => PHRASE_KINDS.find((k) => k.kind === kind)?.name ?? kind;

/**
 * Your phrases as spans (Ludwig 1854): each from its start to the next start or the track's end (`endMs`), with its
 * type and name. Nothing before the first start: those bars are no phrase of yours. The 16-bar lines are only guides.
 * Both ends are cut to the track, 0 to `endMs` (a nudged grid may put starts before it), and a phrase left with no
 * length lies wholly outside it: it has no span. The one place both views (the zoomed view and the overview) cut them.
 * @param {readonly import("../../types/api.d.ts").ApiSection[]} sections in beat order, as the node sends them @param {number} endMs
 * @returns {{ fromMs: number, toMs: number, kind: import("../../types/api.d.ts").ApiSectionKind, name: string }[]}
 */
export const phraseSpans = (sections, endMs) => {
  const inTrack = (/** @type {number} */ ms) => Math.min(endMs, Math.max(0, ms));
  return sections
    .map((s, i) => ({ fromMs: inTrack(s.at_ms), toMs: inTrack(sections[i + 1]?.at_ms ?? endMs), kind: s.kind, name: kindName(s.kind) }))
    .filter((p) => p.toMs > p.fromMs);
};

/**
 * The body of `POST /api/tracks/{hash}/sections` for a phrase key (#305 S1), at the cursor `cursorMs` (the node finds
 * the bar and the phrase), against the grid on screen (`expect`) and your starts on screen (`sections`, their beats and types):
 * 409 `grid_changed` or `sections_changed` when either is no longer what shows. `{ sections: "place", kind }` (p then a
 * letter) places a start of that type on the cursor's bar, `{ sections: "remove" }` (dp) removes the start of the
 * cursor's phrase, and `{ sections: "tail", dir, n }` (> <) moves the next start after the cursor `dir * n` bars.
 * Null when the effect is no such edit.
 * @param {any} effect @param {import("../../types/api.d.ts").ApiGrid | null} grid @param {number} cursorMs @param {readonly import("../../types/api.d.ts").ApiSection[]} sections
 * @returns {import("../../types/api.d.ts").ApiSectionsEdit | null}
 */
export function sectionsEdit(effect, grid, cursorMs, sections) {
  if (typeof effect?.sections !== "string") return null;
  const seen = { expect: expectOf(grid), sections: sectionsSeen(sections) };
  const at_ms = Math.round(cursorMs);
  if (effect?.sections === "place") return { op: "place", at_ms, kind: effect.kind, ...seen };
  if (effect?.sections === "remove") return { op: "remove", at_ms, ...seen };
  if (effect?.sections === "tail") return { op: "tail", at_ms, bars: effect.dir * effect.n, ...seen };
  return null;
}


/**
 * The request of an edit key: where it goes and what it says (a cue's body is an ApiCueEdit). A grid effect is a grid edit (`gridEdit`). A cue effect goes to the
 * cue route as `{ op, at_ms, seen }`: `{ cue: "A".."H" }` (ma to mh) is op "hot" with its `slot`, `{ cueEdit: "memory" }` (mm) is
 * op "memory"; either with a `loop` ({ fromMs, toMs }, a selection: editorKeys) saves a loop, from `at_ms` its start to `to_ms` its end, `{ cueEdit: "delete", target }` (dd, dm, dA to dH) is op "delete" with its `target`: "beat", "memory" or `{ hot: slot }`. `at_ms` is the cursor (the node finds the beat) and `seen` the cues on screen, echoed as they are: the node refuses
 * with 409 when they are no longer what shows. A phrase key (`{ sections: "place" | "remove" | "tail", ... }`) goes to the sections route (`sectionsEdit`).
 * Null when the effect is no edit. `sections` are your phrase starts on screen, as the timeline says them (always: never assumed none).
 * @param {any} effect @param {{ grid: import("../../types/api.d.ts").ApiGrid | null, cues: import("../../types/api.d.ts").ApiCue[], sections: readonly import("../../types/api.d.ts").ApiSection[] }} shown what is on screen @param {number} cursorMs
 * @returns {{ path: "cue", body: import("../../types/api.d.ts").ApiCueEdit } | { path: "grid", body: NonNullable<ReturnType<typeof gridEdit>> } | { path: "sections", body: import("../../types/api.d.ts").ApiSectionsEdit } | null}
 */
export function editRequest(effect, { grid, cues, sections }, cursorMs) {
  const phrase = sectionsEdit(effect, grid, cursorMs, sections);
  if (phrase) return { path: "sections", body: phrase };
  if (effect?.cueEdit === "adopt" || effect?.cueEdit === "revert") return { path: "cue", body: { op: effect.cueEdit, seen: cues } };
  const loop = effect?.loop;
  const at = loop ? { at_ms: Math.round(loop.fromMs), to_ms: Math.round(loop.toMs), seen: cues } : { at_ms: Math.round(cursorMs), seen: cues };
  if (typeof effect?.cue === "string") return { path: "cue", body: { op: "hot", slot: slotIndex(effect.cue), ...at } };
  if (typeof effect?.cueEdit === "string") {
    const target = effect.target && typeof effect.target === "object" ? { hot: slotIndex(effect.target.hot) } : effect.target;
    return { path: "cue", body: { op: effect.cueEdit, ...(target !== undefined && { target }), ...at } };
  }
  const body = gridEdit(effect, grid, cursorMs, cues, sections);
  return body && { path: "grid", body };
}

/** Whether an edit key changes the grid (a preview with the click on is then restarted): a hot cue moves no beat. @param {{ grid?: string }} effect */
export const changesGrid = (effect) => !!effect.grid;

/** What a selection of no beats says when it is to be a loop (editorKeys refuses it up front; the node's 422 `empty_loop` says the same). */
export const EMPTY_LOOP = "A loop needs at least one beat";

/* ------------------------------------------------------------ whose the cues are (#250 C4) */

/** The keys that make rekordbox's cues yours and go back to them (editorKeys KEYMAP; a refused delete names the first). */
export const ADOPT_KEY = "y";
export const REVERT_KEY = "Y";
/** What a revert of cues that are not adopted says (up front, and as the node's 422 `not_adopted`). */
export const NOT_ADOPTED = "These cues aren't from rekordbox: nothing to go back to";
/** @typedef {{ cue_owner?: import("../../types/api.d.ts").ApiCueOwner, cues: readonly unknown[] }} Owned */
/** The cues shown are the import's, and there are some: the editor offers to make them yours. @param {Owned} t */
export const adoptable = (t) => t.cue_owner?.by === "imported" && t.cues.length > 0;
/** The cues are yours, adopted from rekordbox: the editor offers to go back. @param {Owned} t */
export const adopted = (t) => t.cue_owner?.by === "user" && !!t.cue_owner.from;
const MONTHS = "Jan Feb Mar Apr May Jun Jul Aug Sep Oct Nov Dec".split(" ");
/** "28 Dec": the day of `atMs` in `timeZone` (undefined: the viewer's own). @param {number} atMs @param {string} [timeZone] */
const dayText = (atMs, timeZone) => {
  const part = (/** @type {string} */ type) => Number(new Intl.DateTimeFormat("en", { day: "numeric", month: "numeric", timeZone }).formatToParts(atMs).find((p) => p.type === type)?.value);
  return part("day") + " " + MONTHS[part("month") - 1];
};
/**
 * The readout of whose the cues are: "cues: rekordbox's", "cues: yours, from rekordbox · 28 Dec", "cues: yours"; "" without cues or an owner.
 * The day is in `timeZone` (the page leaves it out: the viewer's own). @param {Owned} t @param {string} [timeZone]
 */
export function cueOwnerText(t, timeZone) {
  const o = t.cue_owner;
  if (!o || o.by === "imported") return adoptable(t) ? "cues: rekordbox's" : "";
  return "cues: yours" + (o.from ? ", from " + o.from + (o.at_ms === undefined ? "" : " · " + dayText(o.at_ms, timeZone)) : "");
}
/**
 * Whether a cue that shows is where the delete `effect` aimed (its slot; a cue, or a memory cue or loop, on the beat of
 * `atMs`). The node refused it for no cue of yours there, so such a cue is someone else's: the refusal names y.
 * @param {any} effect @param {{ grid: { beats_ms: number[] } | null, cues: readonly import("../../types/api.d.ts").ApiCue[] }} shown @param {number} atMs
 */
export function theirsAt(effect, { grid, cues }, atMs) {
  if (effect?.cueEdit !== "delete") return false;
  const t = effect.target;
  const beat = beatAt(grid, atMs);
  return cues.some((c) => (typeof t === "object" ? c.index === slotIndex(t.hot) : beatAt(grid, c.at_ms) === beat && (t === "beat" || isMemoryCue(c))));
}
/** @type {Record<string, string>} */
const OWNER_WHAT = { adopt: "make the cues yours", revert: "go back to rekordbox's cues" };

/** What a phrase edit is called (#305 S1). @param {{ sections?: string, kind?: string }} effect */
const sectionsWhat = (effect) => (effect.sections === "place" ? `place the ${kindName(/** @type {string} */ (effect.kind))} start` : effect.sections === "remove" ? "remove the phrase's start" : "move the next phrase's start");

/**
 * What the edit is called in a failure toast ("Couldn't revert the grid"). The grid's "phrase" op is B's: bar 1 here, which has nothing to do with phrases.
 * @param {{ grid?: string, cue?: string, cueEdit?: string, target?: any, loop?: unknown, sections?: string, dir?: number, kind?: string }} effect
 */
export const gridEditWhat = (effect) => (effect.sections ? sectionsWhat(effect) : effect.cueEdit ? OWNER_WHAT[effect.cueEdit] ?? (effect.cueEdit === "delete" ? ({ beat: "delete your cue", memory: "delete your memory cue" })[/** @type {string} */ (effect.target)] ?? `delete your hot cue ${effect.target.hot}` : effect.loop ? "set the memory loop" : "set the memory cue") : effect.cue ? (effect.loop ? "set the hot loop" : "set the hot cue") : ({ revert: "revert the grid", undo: "undo the edit", redo: "redo the edit", bar: "set the bar start", phrase: "set bar 1" })[/** @type {string} */ (effect.grid)] ?? "shift the grid");

/**
 * What a refused grid edit says, by the node's reason; null for a failure the generic toast words.
 * A delete refused where a cue not yours shows (`theirs`, theirsAt) says how to make the cues yours.
 * A phrase edit (#305 S1): `would_cross` is the next start moved onto or past the start after it or the track's end
 * (>), or onto or before the start before it or the track's start (<),
 * `no_next_start` no start after the cursor to move, `no_phrase` the cursor before your first start (dp), and
 * `no_length` a track whose length the node does not know.
 * @param {{ body?: { reason?: string } } | null} e @param {{ grid?: string, cue?: string, cueEdit?: string, target?: any, loop?: unknown, sections?: string, dir?: number }} effect the edit that was refused
 * @param {boolean} [theirs]
 */
export function gridRefusal(e, effect, theirs) {
  const hint = theirs ? `: these cues are rekordbox's; ${ADOPT_KEY} makes them yours` : "";
  const say = {
    grid_changed: "The grid changed elsewhere; shown now",
    cue_changed: "The cue changed elsewhere; shown now",
    sections_changed: "The phrases changed elsewhere; shown now",
    would_cross: Number(effect.dir) < 0 ? "That would move the next phrase's start onto or before the start before it, or before the track's start" : "That would move the next phrase's start onto or past the start after it, or past the track's end",
    no_next_start: "No phrase starts after the cursor",
    no_phrase: "The cursor isn't in a phrase of yours",
    no_length: "The track's length isn't known yet, so its phrases can't be moved",
    no_cue_here: (effect.target === "memory" ? "No memory cue of yours here" : typeof effect.target === "object" ? `No hot cue ${effect.target.hot} of yours` : "No cue of yours here") + hint,
    nothing_to_adopt: "No rekordbox cues to make yours",
    not_rekordbox: "These cues aren't all rekordbox's, so they can't be adopted",
    not_adopted: NOT_ADOPTED,
    no_grid: effect.sections ? "No beat grid for phrases" : effect.cueEdit && effect.cueEdit !== "memory" ? "No beat grid for cues" : effect.cue || effect.cueEdit ? "No beat grid to set a cue on" : effect.grid === "revert" ? "No beat grid to revert" : effect.grid === "bar" ? "No beat grid to set a start on" : effect.grid === "phrase" ? "No beat grid to set bar 1 on" : "No beat grid to shift",
    nothing_beneath: "Nothing to revert to: this is the only grid",
    nothing_to_undo: "Nothing to undo",
    nothing_to_redo: "Nothing to redo",
    empty_loop: EMPTY_LOOP,
    stale_page: "Reload the page: it was opened before loops",
  };
  return say[/** @type {keyof typeof say} */ (e?.body?.reason)] ?? null;
}

/**
 * What shows after a grid edit, from the node's answer to it (the 200, or the 409 that says what shows now): the grid
 * (undefined when the answer has none: nothing to redraw; null is no grid) and the cues, which follow their beats and
 * which the node resolves and sends with the grid, and your phrase starts (#305 S1), whose lines the grid's phrases_ms has.
 * Every answer that shows a grid carries the starts: one without them is `unreadable` (never "no starts"), as a 2xx
 * that is no JSON is (errors.js answerOf), and shows nothing (editUnreadable says so).
 * @param {{ ok: boolean, value?: any, error?: { body?: any } | null }} sent
 * @returns {{ unreadable: true } | { unreadable: false, grid: any, cues: any[] | undefined, cue_owner: import("../../types/api.d.ts").ApiCueOwner | undefined, sections: import("../../types/api.d.ts").ApiSection[] | undefined }}
 */
export function editShown(sent) {
  const body = sent.ok ? sent.value : sent.error?.body;
  if (body?.grid !== undefined && !Array.isArray(body.sections)) return { unreadable: true };
  return { unreadable: false, grid: body?.grid, cues: body?.cues, cue_owner: body?.cue_owner, sections: body?.sections };
}

/**
 * How the request of an edit is said when it fails (core.js call's options): a refusal in its own words (gridRefusal),
 * except one that can't be read (a 409 without sections, editShown), which is left to the editor: it says that once
 * (editUnreadable), never "shown now" first.
 * @param {any} effect @param {boolean} theirs a cue not yours shows where a delete aimed (theirsAt)
 */
export const editCall = (effect, theirs) => ({
  reasons: (/** @type {{ body?: { reason?: string } } | null} */ e) => gridRefusal(e, effect, theirs),
  ignore: (/** @type {{ body?: any } | null} */ e) => editShown({ ok: false, error: e }).unreadable,
});

/**
 * What an edit whose answer can't be read (editShown) says: "Couldn't <what>: The node's answer could not be read.", as
 * the toast of any answer nobody can read (errors.js answerOf, failure). @param {Parameters<typeof gridEditWhat>[0]} effect
 */
export const editUnreadable = (effect) => failure(gridEditWhat(effect), { status: 200, body: { error: UNREADABLE } });

/**
 * Whether a preview that plays starts again from the cursor after a grid edit: only when the click is on (without it
 * nothing audible changed), and a preview the editor started or the node says plays (as for toggleClick).
 * @param {{ click: boolean, mine: boolean, previewing: boolean }} state
 */
export const restartAfterEdit = ({ click, mine, previewing }) => click && (mine || previewing);

/**
 * Everything the scrolling view draws for a window, as plain placements: the pages (to fetch and blit), the lines
 * and the cues in the window. Lines are judged by css px: `dpr` scales device px to them.
 * `playheadMs` (the preview's position, see playheadMs) is placed too, `head` null when there is none or it is out of the window;
 * so is the grid's beat 1 (`beatOne`, from `grid.beat_one_ms` when the grid has one), and the cursor (`cursor`, from the
 * optional `cursorMs`: null when none is given or it is out of the window, which happens while the view follows a playhead), and
 * the selection (`selection`, a span { fromMs, toMs }, as `{ x, endX }` cut to the window; null when none or out of it). A cue says
 * whether its marker is at the `top` (waveformDraw cueOnTop); a loop (a cue with `end_ms`) has its `span` too, placed like the selection.
 * Your phrases (`phrases`, phraseSpans) are bands cut to the window with their type and name, `labelX` where the name goes: their start, null when it is out of the window.
 * One that starts before the track is drawn from the track's start, its name there: phraseSpans cut it, for the overview too.
 * @param {{ win: Window, widthPx: number, dpr: number, durationMs: number, grid: GridLines & { beat_one_ms?: number }, cues: Cue[], playheadMs?: number | null, cursorMs?: number | null, selection?: { fromMs: number, toMs: number } | null, phrases?: ReturnType<typeof phraseSpans> }} view
 */
export function sceneOf({ win, widthPx, dpr, durationMs, grid, cues, playheadMs: head = null, cursorMs = null, selection = null, phrases = [] }) {
  const scroll = scrollOf(win, widthPx); // the one rounding of the scroll; every x below is relative to it and exact (paintScroll snaps each by its centre)
  return {
    head: placed(head, win, scroll),
    cursor: placed(cursorMs, win, scroll),
    selection: selection && spanPlaced(selection.fromMs, selection.toMs, win, scroll),
    beatOne: placed(grid.beat_one_ms, win, scroll),
    phrases: phrases.flatMap((p) => {
      const span = spanPlaced(p.fromMs, p.toMs, win, scroll);
      return span ? [{ ...span, kind: p.kind, name: p.name, labelX: placed(p.fromMs, win, scroll)?.x ?? null }] : [];
    }),
    pages: pagesOf(win, widthPx, durationMs),
    lines: visibleLines(grid, win, widthPx / dpr).map((l) => ({ x: scroll.at(l.ms), kind: l.kind })),
    cues: cues.flatMap((c) => {
      const span = isLoop(c) ? spanPlaced(c.at_ms, c.end_ms, win, scroll) : null; // a loop is there while any of it is
      if (!span && !placed(c.at_ms, win, scroll)) return [];
      const cue = { x: scroll.at(c.at_ms), kind: c.kind, text: cueText(c), top: cueOnTop(c) };
      return [span ? { ...cue, span } : cue];
    }),
  };
}

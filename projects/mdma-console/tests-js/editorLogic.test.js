// The editor's scrolling view as pure rules (ADR-067 section 2): the window of a cursor, the zoom steps, the
// pages, the lines classified and thinned, the cue letters and the overview's window rect. No DOM, no timers.
import { NO_GRID, hotCueMs, motionTarget } from "../static/js/logic.js";
import { NO_GRID_FOR_CLICK, afterPause, afterStart, toggleClick, barBeat, changesGrid, editRequest, editShown, gridEdit, gridEditWhat, gridReadout, gridRefusal, restartAfterEdit, playheadMs, previewDecision, isJumpKind, jumpTarget, jumpTo, memoryCues, motionLines, motionMiss, motionStops, DEFAULT_ZOOM, MIN_BEAT_GAP_PX, NO_LINES, ZOOMS, gridLines, msAt, neighbourPages, overviewRect, pagesOf, sceneOf, followPlayhead, smoothPlayhead, viewWindow, visibleLines, windowOf, xOf, zoomBy } from "../static/js/editorLogic.js";

import { PHRASE_KINDS, editCall, phraseSpans } from "../static/js/editorLogic.js";
import { ADOPT_KEY, EMPTY_LOOP, NOT_ADOPTED, adoptable, adopted, cueOwnerText, theirsAt, beatAt, selectedSpan, selectionAnchor, selectionSpan, selectionText } from "../static/js/editorLogic.js";
import { DRAG_PX, NO_GRAB, NO_PINCH, NO_WHEEL, PINCH_STEP_PX, dragTarget, grabStep, isDrag, pinchStep, wheelStep, wheelTarget } from "../static/js/editorLogic.js";
import { wheelPx } from "../static/js/wheel.js";
import { cueOnTop, cueText, hotCueLetter } from "../static/js/waveformDraw.js";

function eq(actual, expected) {
  const [a, e] = [JSON.stringify(actual), JSON.stringify(expected)];
  if (a !== e) throw new Error("expected " + e + ", got " + a);
}

/** The lists of a 120 BPM grid in 4/4 with the first beat at 100 ms, over `durationMs` (the node's `lines`). */
function gridOf(durationMs, bpm = 120, bars = 4, perPhrase = 16) {
  const beat = 60000 / bpm;
  const every = (n) => Array.from({ length: Math.floor((durationMs - 100) / (beat * n)) + 1 }, (_, i) => Math.round(100 + i * beat * n));
  return { beats_ms: every(1), bars_ms: every(bars), phrases_ms: every(bars * perPhrase) };
}

const LINES = [100, 600, 1100, 1600];
const CUES = [
  { at_ms: 900, kind: "memory", label: null, index: null },
  { at_ms: 300, kind: "memory", label: null, index: null },
  { at_ms: 500, kind: "hot", label: null, index: 1 },
  { at_ms: 700, kind: "loop", label: null, index: null },
  { at_ms: 50, kind: "hot", label: null, index: 0 },
];

Deno.test("motion: from exactly on a line the first step goes to the next one", () => {
  eq(motionTarget(LINES, 600, 1, 1), 1100);
  eq(motionTarget(LINES, 600, -1, 1), 100);
});

Deno.test("motion: from between lines the first step goes to the nearest one that way", () => {
  eq(motionTarget(LINES, 700, 1, 1), 1100);
  eq(motionTarget(LINES, 700, -1, 1), 600);
  eq(motionTarget(LINES, 0, 1, 1), 100);
});

Deno.test("motion: a count steps that many lines, on or between lines", () => {
  eq(motionTarget(LINES, 100, 1, 2), 1100);
  eq(motionTarget(LINES, 700, 1, 2), 1600);
  eq(motionTarget(LINES, 1600, -1, 3), 100);
  eq(motionTarget(LINES, 1000, -1, 2), 100);
});

Deno.test("motion: past the last line that way a count stops on it; none that way is null", () => {
  eq(motionTarget(LINES, 600, 1, 99), 1600);
  eq(motionTarget(LINES, 600, -1, 99), 100);
  eq(motionTarget(LINES, 1600, 1, 1), null);
  eq(motionTarget(LINES, 5000, 1, 1), null);
  eq(motionTarget(LINES, 100, -1, 1), null);
  eq(motionTarget(LINES, 50, -1, 4), null);
});

Deno.test("motion: no lines is null both ways", () => {
  eq(motionTarget([], 500, 1, 1), null);
  eq(motionTarget([], 500, -1, 3), null);
});

Deno.test("memory cues: the memory kind and memory loops (a loop without a pad), in time order; hot cues are not", () => {
  eq(memoryCues(CUES), [300, 700, 900]);
  eq(memoryCues([]), []);
  eq(memoryCues(CUES.filter((c) => c.kind === "hot")), []);
  eq(motionTarget(memoryCues(CUES), 300, 1, 1), 700);
  eq(motionTarget(memoryCues(CUES), 500, -1, 1), 300);
});

Deno.test("motionLines: each kind walks its own list, memory the cues, no grid nothing", () => {
  const grid = { beats_ms: [1, 2, 3], bars_ms: [1, 3], phrases_ms: [1] };
  const data = { grid, cues: CUES };
  eq(motionLines(data, "beat"), [1, 2, 3]);
  eq(motionLines(data, "bar"), [1, 3]);
  eq(motionLines(data, "phrase"), [1]);
  eq(motionLines(data, "memory"), [300, 700, 900]);
  eq(motionLines({ grid: null, cues: [] }, "beat"), []);
  eq(motionLines({ grid: null, cues: [] }, "memory"), []);
});

Deno.test("motionStops: a grid step also stops at the start of the track, a beat step at its end; memory cues and no lines stay as they are", () => {
  const grid = { beats_ms: [460, 922], bars_ms: [0, 922], phrases_ms: [922] };
  const data = { grid, cues: CUES };
  eq(motionStops(data, "beat", 1_000), [0, 460, 922, 1_000]);
  eq(motionStops(data, "beat", 922), [0, 460, 922]);
  eq(motionStops(data, "bar", 1_000), [0, 922]); // a line at 0 already: no second stop there
  eq(motionStops(data, "phrase", 1_000), [0, 922]);
  eq(motionStops(data, "memory", 1_000), [300, 700, 900]);
  eq(motionStops({ grid: null, cues: [] }, "beat", 1_000), []);
});

Deno.test("hot cues are found by pad; no cue, or a cue without a pad, is null", () => {
  eq(hotCueMs(CUES, 0), 50);
  eq(hotCueMs(CUES, 1), 500);
  eq(hotCueMs(CUES, 2), null);
  eq(hotCueMs([{ at_ms: 5, kind: "hot", label: null, index: null }], 0), null);
  eq(hotCueMs([{ at_ms: 5, kind: "memory", label: null, index: 0 }], 0), null);
});

Deno.test("a jump to a hot cue letter finds the cue of that pad", () => {
  eq(["A", "B", "C"].map((l) => jumpTarget(CUES, null, l)), [50, 500, null]);
});

Deno.test("a miss says why: at the end, no memory cues, no grid, or no lines of that kind", () => {
  const grid = { beats_ms: [], bars_ms: [], phrases_ms: [] };
  eq(motionMiss({ grid }, "beat", [1]), "No more that way");
  eq(motionMiss({ grid: null }, "memory", [1]), "No more that way");
  eq(motionMiss({ grid }, "memory", []), "No memory cues");
  eq(motionMiss({ grid: null }, "memory", []), "No memory cues");
  eq(motionMiss({ grid: null }, "bar", []), NO_GRID);
  eq(motionMiss({ grid }, "phrase", []), "No phrases in this grid");
  eq(motionMiss({ grid }, "beat", []), "No beats in this grid");
});

Deno.test("memory cue moves are jumps, grid steps are not: '' returns from an H or L", () => {
  eq(["beat", "bar", "phrase", "memory"].map(isJumpKind), [false, false, false, true]);
  const to = motionTarget(memoryCues(CUES), 500, 1, 1);
  eq(jumpTo(500, to), { cursorMs: 700, back: 500 });
});

Deno.test("jumps keep one place back: '' returns to it and is itself a jump", () => {
  let at = { cursorMs: 1000, back: null };
  eq(jumpTarget(CUES, at.back, "back"), null); // no jump yet
  at = jumpTo(at.cursorMs, jumpTarget(CUES, at.back, "A"));
  eq(at, { cursorMs: 50, back: 1000 });
  at = jumpTo(at.cursorMs, jumpTarget(CUES, at.back, "back"));
  eq(at, { cursorMs: 1000, back: 50 });
  at = jumpTo(at.cursorMs, jumpTarget(CUES, at.back, "back"));
  eq(at, { cursorMs: 50, back: 1000 });
  eq(jumpTarget(CUES, 7, "C"), null);
});

Deno.test("zoom: steps 4/8/16/32/64 seconds, 16 by default", () => {
  eq(ZOOMS, [4, 8, 16, 32, 64]);
  eq(DEFAULT_ZOOM, 16);
});

Deno.test("zoom in is the next tighter step and zoom out the next wider, both stop at the ends", () => {
  eq(zoomBy(16, 1), 8);
  eq(zoomBy(16, -1), 32);
  eq(zoomBy(4, 1), 4);
  eq(zoomBy(64, -1), 64);
  eq([4, 8, 16, 32, 64].map((z) => zoomBy(z, 1)), [4, 4, 8, 16, 32]);
  eq([4, 8, 16, 32, 64].map((z) => zoomBy(z, -1)), [8, 16, 32, 64, 64]);
});

const WHEEL = { deltaX: 0, deltaY: 0, deltaMode: 0 };

Deno.test("wheel: a vertical or horizontal delta moves the cursor by its pixels at the zoom (16 s over 1000 px is 16 ms a px)", () => {
  eq(wheelTarget({ ...WHEEL, deltaY: 100 }, 10000, 16, 1000, 60000), 11600);
  eq(wheelTarget({ ...WHEEL, deltaX: -50 }, 10000, 16, 1000, 60000), 9200);
  eq(wheelTarget({ ...WHEEL, deltaY: 100 }, 10000, 4, 1000, 60000), 10400); // zoomed in, the same swipe goes less far
});

Deno.test("zoom: more than one step at a time stays within the steps", () => {
  eq([zoomBy(16, 2), zoomBy(16, -2), zoomBy(16, 5), zoomBy(16, -5), zoomBy(16, 0)], [4, 64, 4, 64, 16]);
});

Deno.test("wheelPx: the larger axis in css px, a line 16 px and a page the width", () => {
  eq([wheelPx({ ...WHEEL, deltaY: -30, deltaX: 10 }, 500), wheelPx({ ...WHEEL, deltaX: 2, deltaMode: 1 }, 500), wheelPx({ ...WHEEL, deltaY: 1, deltaMode: 2 }, 500)], [-30, 32, 500]);
});

/** Feed pinch events (Ctrl+wheel deltas, or "idle") to pinchStep, keeping its state; the zoom steps of each. */
function pinching(events) {
  let state = NO_PINCH;
  return events.map((event) => {
    const out = pinchStep(state, event === "idle" ? { type: "idle" } : { type: "wheel", deltaY: event, deltaMode: 0, widthPx: 1000 });
    state = out.state;
    return out.steps;
  });
}

Deno.test("pinch: spreading (Ctrl+wheel up) zooms in a step per PINCH_STEP_PX, pinching zooms out; small deltas add up", () => {
  eq(PINCH_STEP_PX, 70);
  eq(pinching([-30, -30, -30, -30, -30]), [0, 0, 1, 0, 1]);
  eq(pinching([40, 40]), [0, -1]);
  eq(pinching([-300]), [4]); // one big delta is several steps
});

Deno.test("pinch: turning back starts over, and so does a pause (idle); a mouse's Ctrl+wheel notch is a step", () => {
  eq(pinching([-60, 20, 60]), [0, 0, -1]); // the 60 towards zooming in is dropped when it turns back
  eq(pinching([-60, "idle", -60]), [0, 0, 0]);
  eq(pinching([100, 100]), [-1, -1]);
  eq(pinchStep(NO_PINCH, { type: "wheel", deltaY: -5, deltaMode: 1, widthPx: 1000 }).steps, 1); // lines count 16 px
});

Deno.test("wheel: the larger axis wins, so a diagonal swipe does not add up", () => {
  eq(wheelTarget({ ...WHEEL, deltaX: 10, deltaY: -100 }, 10000, 16, 1000, 60000), 8400);
});

Deno.test("wheel: lines and pages count as 16 px and a view's width", () => {
  eq(wheelTarget({ ...WHEEL, deltaY: 1, deltaMode: 1 }, 10000, 16, 1000, 60000), 10256);
  eq(wheelTarget({ ...WHEEL, deltaY: 1, deltaMode: 2 }, 10000, 16, 1000, 60000), 26000);
});

Deno.test("wheel: the cursor stays within the track", () => {
  eq(wheelTarget({ ...WHEEL, deltaY: -9999 }, 500, 16, 1000, 60000), 0);
  eq(wheelTarget({ ...WHEEL, deltaY: 9999 }, 59000, 16, 1000, 60000), 60000);
});

Deno.test("wheel: no delta or no room leaves the cursor where it is", () => {
  eq(wheelTarget(WHEEL, 1234, 16, 1000, 60000), 1234);
  eq(wheelTarget({ ...WHEEL, deltaY: 100 }, 1234, 16, 0, 60000), 1234);
});

Deno.test("drag: the track slides with the pointer: dragging left goes later, right earlier (16 ms a px)", () => {
  eq(dragTarget(10000, -100, 16, 1000, 60000), 11600);
  eq(dragTarget(10000, 100, 16, 1000, 60000), 8400);
  eq(dragTarget(10000, -100, 4, 1000, 60000), 10400);
});

Deno.test("drag: stays within the track and does nothing without room", () => {
  eq(dragTarget(500, 9999, 16, 1000, 60000), 0);
  eq(dragTarget(59000, -9999, 16, 1000, 60000), 60000);
  eq(dragTarget(1234, -50, 16, 0, 60000), 1234);
});

/** Feed events to grabStep, keeping its state; returns what each produced. */
function gesture(events, state = NO_GRAB) {
  return events.map((event) => {
    const out = grabStep(state, event);
    state = out.state;
    return { scrubTo: out.scrubTo, pick: out.pick };
  });
}
const DOWN = { type: "down", x: 500, baseMs: 10000 };
const move = (x) => ({ type: "move", x, zoomSec: 16, widthPx: 1000, durationMs: 60000 });

Deno.test("grab: a pointer that stays put is a click and picks the clicked time", () => {
  eq(gesture([DOWN, move(502), { type: "up" }, { type: "click", ms: 4321 }]), [{}, {}, {}, { pick: 4321 }]);
});

Deno.test("grab: past the threshold the pointer drags from where the view was, and the click that ends it picks nothing", () => {
  eq(gesture([DOWN, move(450), move(400), { type: "up" }, { type: "click", ms: 4321 }]), [{}, { scrubTo: 10800 }, { scrubTo: 11600 }, {}, {}]);
});

Deno.test("grab: a drag that comes back to where it began still drags (no pick on its click)", () => {
  eq(gesture([DOWN, move(450), move(500), { type: "up" }, { type: "click", ms: 4321 }]).map((o) => o.pick), [undefined, undefined, undefined, undefined, undefined]);
});

Deno.test("grab: a cancelled drag does not swallow the next click", () => {
  eq(gesture([DOWN, move(400), { type: "cancel" }, { type: "click", ms: 777 }]).map((o) => o.pick), [undefined, undefined, undefined, 777]);
});

Deno.test("grab: a drag whose click never came does not swallow the click after the next pointerdown", () => {
  eq(gesture([DOWN, move(400), { type: "up" }, DOWN, { type: "up" }, { type: "click", ms: 5 }]).map((o) => o.pick), [undefined, undefined, undefined, undefined, undefined, 5]);
});

const TICK = { type: "wheel", deltaX: 0, deltaY: 100, deltaMode: 0, baseMs: 10000, zoomSec: 16, widthPx: 1000, durationMs: 60000 };

/** Feed events to wheelStep, keeping its state; returns where each scrolled to. */
function wheeling(events) {
  let state = NO_WHEEL;
  return events.map((event) => {
    const out = wheelStep(state, event);
    state = out.state;
    return out.scrubTo;
  });
}

Deno.test("wheel gesture: events add up from where the last one went, not from the (stale) base each carries", () => {
  eq(wheeling([TICK, TICK, TICK]), [11600, 13200, 14800]); // the playhead still says 10000 until the seek answers
});

Deno.test("wheel gesture: after idle the next event starts from its base again", () => {
  eq(wheeling([TICK, TICK, { type: "idle" }, { ...TICK, baseMs: 20000 }]), [11600, 13200, undefined, 21600]);
});

Deno.test("wheel gesture: it stays within the track and idle with nothing going on is nothing", () => {
  eq(wheeling([{ ...TICK, deltaY: -9999 }, { ...TICK, deltaY: -9999 }]), [0, 0]);
  eq(wheeling([{ type: "idle" }]), [undefined]);
});

Deno.test("grab: moves with no pointer down do nothing", () => {
  eq(gesture([move(100)]), [{}]);
});

Deno.test("drag: a click moves less than a few px, a drag at least that", () => {
  eq([0, 1, -3, 3.9].map(isDrag), [false, false, false, false]);
  eq([DRAG_PX, -DRAG_PX, 40].map(isDrag), [true, true, true]);
});

Deno.test("zoom: a value that is not a step counts as the nearest one", () => {
  eq(zoomBy(15, 1), 8);
  eq(zoomBy(100, -1), 64);
  eq(zoomBy(0, 1), 4);
});

Deno.test("the window is the zoom wide with the cursor in the middle", () => {
  eq(viewWindow(60000, 16), { fromMs: 52000, toMs: 68000 });
  eq(viewWindow(0, 4), { fromMs: -2000, toMs: 2000 }); // it may reach before the start
  eq(viewWindow(500, 16).toMs - viewWindow(500, 16).fromMs, 16000);
});

Deno.test("xOf and msAt are inverse along the view, and a click is kept within the track", () => {
  const win = viewWindow(60000, 16);
  eq(xOf(60000, win, 1000), 500); // the cursor is in the middle
  eq(xOf(52000, win, 1000), 0);
  eq(xOf(68000, win, 1000), 1000);
  eq(msAt(500, win, 1000, 200000), 60000);
  eq(msAt(250, win, 1000, 200000), 56000);
  eq(msAt(0, viewWindow(1000, 16), 800, 200000), 0); // before the start of the track: the start
  eq(msAt(800, viewWindow(199000, 16), 800, 200000), 200000); // past its end: the end
});

Deno.test("the overview marks the window, within the track", () => {
  eq(overviewRect(viewWindow(60000, 16), 200000), { from_ms: 52000, to_ms: 68000 });
  eq(overviewRect(viewWindow(1000, 16), 200000), { from_ms: 0, to_ms: 9000 });
  eq(overviewRect(viewWindow(199000, 16), 200000), { from_ms: 191000, to_ms: 200000 });
});

Deno.test("hot cue index to letter: pad 0 is A, up to H, nothing else is a letter", () => {
  eq([0, 1, 2, 3, 4, 5, 6, 7].map(hotCueLetter).join(""), "ABCDEFGH");
  eq([hotCueLetter(8), hotCueLetter(-1), hotCueLetter(null), hotCueLetter(undefined), hotCueLetter(1.5)], [null, null, null, null, null]);
});

Deno.test("cue markers: a hot cue says its letter, a loop L, a memory cue nothing", () => {
  eq(cueText({ at_ms: 0, kind: "hot", index: 2 }), "C");
  eq(cueText({ at_ms: 0, kind: "hot", index: null }), "•");
  eq(cueText({ at_ms: 0, kind: "hot", index: 9 }), "•");
  eq(cueText({ at_ms: 0, kind: "loop", index: null }), "L");
  eq(cueText({ at_ms: 0, kind: "memory", index: null }), "");
});

Deno.test("pages: the fixed time pages the window touches, as wide as the view, at their x", () => {
  // 16 s window centred on 60 s: 52 s to 68 s; pages of 16 s: [48,64) and [64,80)
  eq(pagesOf(viewWindow(60000, 16), 1000, 200000), [
    { startSec: 48, endSec: 64, x: -250 },
    { startSec: 64, endSec: 80, x: 750 },
  ]);
  // the window is exactly the page: one page, at 0
  eq(pagesOf(viewWindow(56000, 16), 1000, 200000), [{ startSec: 48, endSec: 64, x: 0 }]);
});

Deno.test("pages: scrolling only moves x, pages are the same ones until the window leaves them", () => {
  const at = (cursorMs) => pagesOf(viewWindow(cursorMs, 16), 1000, 200000);
  eq(at(60000).map((p) => p.startSec), [48, 64]);
  eq(at(64000).map((p) => p.startSec), [48, 64]);
  eq(at(64000)[0].x - at(60000)[0].x, -250); // 4 s of 16 over 1000 px
  eq(at(72000).map((p) => p.startSec), [64]);
  eq(at(80000).map((p) => p.startSec), [64, 80]);
});

Deno.test("pages: none outside the track, so the start and the end of the track fetch nothing before or after it", () => {
  eq(pagesOf(viewWindow(0, 16), 1000, 200000).map((p) => p.startSec), [0]); // -8 s..8 s: page -1 is outside
  eq(pagesOf(viewWindow(200000, 16), 1000, 200000).map((p) => p.startSec), [192]); // 192..208 reads 192..200
  eq(pagesOf(viewWindow(-50000, 16), 1000, 200000), []);
  eq(pagesOf(viewWindow(500000, 16), 1000, 200000), []);
  eq(pagesOf(viewWindow(10000, 16), 1000, 0), []); // a track of no known length
});

Deno.test("pages: a page of another zoom is another page", () => {
  eq(pagesOf(viewWindow(60000, 4), 1000, 200000).map((p) => [p.startSec, p.endSec]), [[56, 60], [60, 64]]);
  eq(pagesOf(viewWindow(60000, 64), 1000, 200000).map((p) => [p.startSec, p.endSec]), [[0, 64], [64, 128]]);
});

Deno.test("neighbours: the pages before and after those shown, only within the track", () => {
  const near = (cursorMs, durationMs = 200000) => neighbourPages(pagesOf(viewWindow(cursorMs, 16), 1000, durationMs), durationMs).map((p) => p.startSec);
  eq(near(60000), [32, 80]); // shown: 48 and 64
  eq(near(8000), [16]); // shown: 0; nothing before the start
  eq(near(196000), [160]); // shown: 176 and 192; nothing after the end
  eq(near(10000, 0), []); // no pages shown, none next to them
});

Deno.test("pages: a cursor between whole ms does not move the page boundaries", () => {
  for (const cursorMs of [60000.3, 60000.1 + 0.2, 123456.789]) {
    for (const p of pagesOf(viewWindow(cursorMs, 16), 1000, 200000)) eq(p.startSec % 16, 0);
  }
});

Deno.test("lines: phrase over bar over beat, each time once at its strongest kind", () => {
  const grid = { beats_ms: [100, 600, 1100, 1600, 2100], bars_ms: [100, 2100], phrases_ms: [100] };
  eq(visibleLines(grid, { fromMs: 0, toMs: 3000 }, 3000, 0), [
    { ms: 100, kind: "phrase" },
    { ms: 600, kind: "beat" },
    { ms: 1100, kind: "beat" },
    { ms: 1600, kind: "beat" },
    { ms: 2100, kind: "bar" },
  ]);
});

Deno.test("lines: only those in the window, the ends included, in time order", () => {
  const grid = gridOf(60000);
  const lines = visibleLines(grid, { fromMs: 5100, toMs: 7100 }, 4000, 0);
  eq(lines.map((l) => l.ms), [5100, 5600, 6100, 6600, 7100]);
  eq(lines.map((l) => l.kind), ["beat", "beat", "bar", "beat", "beat"]); // a bar every 2000 ms from 100: 4100, 6100
});

Deno.test("lines: beats too dense for the zoom are dropped whole, every bar is kept", () => {
  // 64 s over 300 px: a beat (500 ms) is 2.3 px, a bar 9.4 px
  const grid = gridOf(70000);
  const win = { fromMs: 0, toMs: 64000 };
  const lines = visibleLines(grid, win, 300);
  eq(lines.some((l) => l.kind === "beat"), false); // never every second beat: that would look like another tempo
  const inWin = (list) => list.filter((ms) => ms <= 64000);
  eq(lines.map((l) => l.ms), inWin(grid.bars_ms));
  eq(lines.filter((l) => l.kind === "phrase").map((l) => l.ms), inWin(grid.phrases_ms));
});

Deno.test("lines: bars too dense as well leave only the phrases", () => {
  // 64 s over 100 px: a bar (2000 ms) is 3.1 px, a phrase 50 px
  const grid = gridOf(70000);
  const lines = visibleLines(grid, { fromMs: 0, toMs: 64000 }, 100);
  eq(lines, [{ ms: 100, kind: "phrase" }, { ms: 32100, kind: "phrase" }]);
});

Deno.test("lines: far enough apart, every beat is kept; the rule is the gap in px, not the zoom", () => {
  const grid = gridOf(70000);
  const win = { fromMs: 0, toMs: 16000 };
  const roomy = visibleLines(grid, win, 1000); // a beat is 31 px
  eq(roomy.map((l) => l.ms), grid.beats_ms.filter((ms) => ms <= 16000));
  eq(visibleLines(grid, win, 160).some((l) => l.kind === "beat"), false); // a beat is 5 px: under the default gap
  eq(visibleLines(grid, win, 160, 4).length, roomy.length); // with a 4 px gap they all show
  eq(MIN_BEAT_GAP_PX, 6);
});

Deno.test("lines: whole-ms rounding that alternates the gaps does not flip the verdict while scrolling", () => {
  // beats 344 and 345 ms apart; the gap limit is 344.5 ms: 6 px at 600 px over 34.45 s
  const beats_ms = Array.from({ length: 400 }, (_, i) => 100 + i * 344 + Math.floor(i / 2));
  const gaps = new Set(beats_ms.slice(1).map((ms, i) => ms - beats_ms[i]));
  eq([...gaps].sort(), [344, 345]);
  const grid = { beats_ms, bars_ms: [], phrases_ms: [] };
  const verdicts = new Set();
  for (let cursorMs = 5000; cursorMs < 130000; cursorMs += 370) {
    verdicts.add(visibleLines(grid, viewWindow(cursorMs, 34.45), 600).some((l) => l.kind === "beat"));
  }
  eq(verdicts.size, 1);
});

Deno.test("lines: the same grid thins the same way at any pixel ratio", () => {
  const grid = gridOf(70000);
  const at = (dpr) => sceneOf({ win: viewWindow(32000, 64), widthPx: 300 * dpr, dpr, durationMs: 70000, grid, cues: [] }).lines.map((l) => l.kind);
  eq(at(2), at(1));
  eq(at(1).includes("beat"), false);
  const roomy = (dpr) => sceneOf({ win: viewWindow(8000, 16), widthPx: 1000 * dpr, dpr, durationMs: 70000, grid, cues: [] }).lines.length;
  eq(roomy(2), roomy(1));
});

Deno.test("lines: scrolling does not change what is thinned", () => {
  const grid = gridOf(70000);
  for (const c of [1000, 20000, 20250, 35000, 50000]) {
    const kinds = visibleLines(grid, viewWindow(c, 64), 300).map((l) => l.kind);
    eq(kinds.includes("beat"), false);
    eq(kinds.includes("bar"), true);
  }
});

Deno.test("lines: a track without a grid has empty line lists", () => {
  eq(gridLines({ grid: null }), NO_LINES);
  eq(NO_LINES, { beats_ms: [], bars_ms: [], phrases_ms: [] });
  eq(visibleLines(gridLines({ grid: null }), { fromMs: 0, toMs: 16000 }, 1000), []);
  const grid = gridOf(1000);
  eq(gridLines({ grid }), grid);
});

Deno.test("scene: the pages, lines and cues of a cursor, placed in device px, with the cursor in the middle", () => {
  const grid = { beats_ms: [100, 600, 1100, 1600, 2100], bars_ms: [100, 2100], phrases_ms: [100] };
  const cues = [{ at_ms: 1100, kind: "hot", index: 1 }, { at_ms: 1600, kind: "memory", index: null }, { at_ms: 30000, kind: "hot", index: 0 }];
  const scene = sceneOf({ win: viewWindow(1100, 4), widthPx: 2000, dpr: 2, durationMs: 5000, grid, cues });
  eq(scene.pages, [{ startSec: 0, endSec: 4, x: 450 }]); // 0 s is 0.9 s into a 4 s window: 450 px of 2000
  eq(scene.lines, [{ x: 500, kind: "phrase" }, { x: 750, kind: "beat" }, { x: 1000, kind: "beat" }, { x: 1250, kind: "beat" }, { x: 1500, kind: "bar" }]);
  eq(scene.cues, [{ x: 1000, kind: "hot", text: "B", top: true }, { x: 1250, kind: "memory", text: "", top: false }]); // the cue at 30 s is out of the window
  eq(scene.head, null); // no preview
});

Deno.test("scene: a selection is a span placed like the lines, cut to the window; none, or one out of the window, is null", () => {
  const view = (selection) => sceneOf({ win: viewWindow(1100, 4), widthPx: 2000, dpr: 2, durationMs: 50000, grid: NO_LINES, cues: [], selection }).selection;
  eq(view({ fromMs: 600, toMs: 2100 }), { x: 750, endX: 1500 });
  eq(view({ fromMs: 2100, toMs: 9000 }), { x: 1500, endX: 2000 }); // runs on past the window's end (3.1 s)
  eq(view({ fromMs: -5000, toMs: 9000 }), { x: 0, endX: 2000 });
  eq([view({ fromMs: 4000, toMs: 9000 }), view(null), view(undefined)], [null, null, null]);
});

const BEATS = { beats_ms: [100, 600, 1100, 1600, 2100], bars_ms: [100], phrases_ms: [100], beats_per_bar: 4 };

Deno.test("beatAt: the cursor's beat is the nearest beat, as the node places a cue; none without a grid or beats", () => {
  eq([beatAt(BEATS, 0), beatAt(BEATS, 349), beatAt(BEATS, 351), beatAt(BEATS, 1100), beatAt(BEATS, 9000)], [100, 100, 600, 1100, 2100]);
  eq([beatAt(null, 500), beatAt({ ...BEATS, beats_ms: [] }, 500)], [null, null]);
});

Deno.test("a selection spans its anchor beat to the cursor's beat, either way round", () => {
  eq([selectionSpan(600, 2100), selectionSpan(2100, 600), selectionSpan(600, 600)], [{ fromMs: 600, toMs: 2100 }, { fromMs: 600, toMs: 2100 }, { fromMs: 600, toMs: 600 }]);
});

Deno.test("selectedSpan: what shows of a selection is its anchor to the beat nearest the cursor; none without a selection or a grid", () => {
  eq([selectedSpan({ anchorMs: 1600 }, BEATS, 640), selectedSpan({ anchorMs: 600 }, BEATS, 2000), selectedSpan(null, BEATS, 640), selectedSpan({ anchorMs: 600 }, null, 640)], [{ fromMs: 600, toMs: 1600 }, { fromMs: 600, toMs: 2100 }, null, null]);
});

Deno.test("selectionText: the status says how many beats are selected, and the bars when they are whole", () => {
  eq([selectionText({ fromMs: 600, toMs: 1100 }, BEATS), selectionText({ fromMs: 100, toMs: 2100 }, BEATS), selectionText({ fromMs: 600, toMs: 600 }, BEATS), selectionText({ fromMs: 100, toMs: 1600 }, BEATS)], ["SEL 1 beat", "SEL 4 beats (1 bar)", "SEL 0 beats", "SEL 3 beats"]);
  eq(selectionText({ fromMs: 100, toMs: 4100 }, { ...BEATS, beats_ms: [100, 600, 1100, 1600, 2100, 2600, 3100, 3600, 4100], beats_per_bar: 4 }), "SEL 8 beats (2 bars)");
});

Deno.test("selectionAnchor: after a grid edit the anchor is on the nearest beat of the grid shown; without a grid there is no selection", () => {
  eq([selectionAnchor({ anchorMs: 590 }, BEATS), selectionAnchor({ anchorMs: 600 }, BEATS), selectionAnchor({ anchorMs: 600 }, null), selectionAnchor(null, BEATS)], [{ anchorMs: 600 }, { anchorMs: 600 }, null, null]);
});

Deno.test("scene: the preview playhead is placed like a line when it is in the window, else not at all", () => {
  const view = (playheadMs) => sceneOf({ win: viewWindow(1100, 4), widthPx: 2000, dpr: 2, durationMs: 5000, grid: NO_LINES, cues: [], playheadMs }).head;
  eq(view(1600), { x: 1250 });
  eq(view(0), { x: 450 });
  eq(view(4000), null); // past the window
  eq(view(null), null);
});

/** A grid as the node sends it: beat n at first + round(n * period) (whole ms), the beats from 0 ms on, `before` of them before beat 1. */
function nodeGrid({ first, bpm, perBar = 4, before = 3, count = 40, source = "rekordbox_stick" }) {
  const period = 60000 / bpm;
  const beats_ms = Array.from({ length: before + count }, (_, i) => first + Math.round((i - before) * period));
  const bpm_hundredths = Math.round(bpm * 100);
  return { bpm, beats_per_bar: perBar, first_beat_ms: first, bpm_hundredths, nano_bpm: bpm_hundredths * 10_000_000, first_beat_ns: first * 1_000_000, beat_one: 0, beat_one_ms: first, first_beat_number: -before, by: "rekordbox", source, beats_ms };
}

Deno.test("barBeat: beat 1 is 1.1, beats wrap every beats_per_bar, a beat before 1.1 is 0.4, earlier bars go negative", () => {
  const grid = nodeGrid({ first: 4000, bpm: 120, before: 8, count: 80 }); // a beat every 500 ms, 8 beats before beat 1
  const at = (ms) => barBeat(ms, grid);
  eq(at(4000), "1.1");
  eq(at(4500), "1.2");
  eq(at(5500), "1.4");
  eq(at(6000), "2.1"); // wraps
  eq(at(4250), "1.1"); // between beats: the beat it is in
  eq(at(3500), "0.4");
  eq(at(2000), "0.1");
  eq(at(1500), "-1.4"); // bars before 1.1 count down through 0 into the negatives
  eq(at(4000 + 4 * 500 * 16), "17.1");
  const triple = nodeGrid({ first: 4000, bpm: 120, perBar: 3, before: 8, count: 20 });
  eq([4000, 5500, 7000].map((ms) => barBeat(ms, triple)), ["1.1", "2.1", "3.1"]);
});

Deno.test("barBeat: before the first listed beat is the beat before it", () => {
  const grid = nodeGrid({ first: 1700, bpm: 128, before: 3, count: 4 }); // first listed beat at 294 ms
  eq(barBeat(grid.beats_ms[0], grid), "0.2"); // 3 beats before 1.1
  eq(barBeat(0, grid), "0.1"); // before the first listed beat: one more back
});

Deno.test("barBeat: the readout steps exactly at each drawn beat line of a whole-ms grid", () => {
  const grid = nodeGrid({ first: 156, bpm: 128, before: 0, count: 64 }); // 468.75 ms a beat: lines at 156, 625 (624.75 rounded), 1094 ...
  grid.beats_ms.forEach((line, i) => {
    const want = Math.floor(i / 4) + 1 + "." + ((i % 4) + 1);
    eq([i, barBeat(line, grid)], [i, want]); // on the line
    if (i) eq([i, barBeat(line - 1, grid)], [i, Math.floor((i - 1) / 4) + 1 + "." + (((i - 1) % 4) + 1)]); // a ms before: the previous beat
  });
});

Deno.test("barBeat: none when the node gave no lines", () => {
  eq(barBeat(1000, { ...nodeGrid({ first: 1000, bpm: 120 }), first_beat_number: null }), null);
  eq(barBeat(1000, { ...nodeGrid({ first: 1000, bpm: 120 }), beats_ms: [], first_beat_number: null }), null);
});

Deno.test("barBeat: a grid anchored before the track counts from the node's first_beat_number", () => {
  // A 0 ms grid nudged 5 ms earlier: beat 1 at -5 is outside the track; the first line (495) is one beat after it, so 1.2.
  const nudged = { bpm: 120, beats_per_bar: 4, beats_ms: [495, 995, 1495, 1995, 2495], first_beat_number: 1 };
  eq(barBeat(495, nudged), "1.2");
  eq(barBeat(1995, nudged), "2.1");
  eq(barBeat(0, nudged), "1.1"); // before the first line: the beat it is in, one more back
});

Deno.test("gridReadout: position, bpm and source; without a grid why there is none", () => {
  const grid = nodeGrid({ first: 156, bpm: 128, before: 0 });
  eq(gridReadout({ grid }, 156), "1.1 · 128.00 BPM · rekordbox stick");
  eq(gridReadout({ grid: { ...grid, source: "rekordbox_xml" } }, 156), "1.1 · 128.00 BPM · rekordbox xml");
  eq(gridReadout({ grid: { ...grid, source: "unknown" } }, 156), "1.1 · 128.00 BPM · imported");
  eq(gridReadout({ grid: { ...grid, first_beat_number: null } }, 156), "128.00 BPM · rekordbox stick"); // no position to give
  eq(gridReadout({ grid: null }, 156), NO_GRID);
});

Deno.test("gridReadout: the user's own grid says it was edited in MDMA, whatever its source", () => {
  const grid = nodeGrid({ first: 156, bpm: 128, before: 0 });
  eq(gridReadout({ grid: { ...grid, by: "user" } }, 156), "1.1 · 128.00 BPM · edited in MDMA");
  eq(gridReadout({ grid: { ...grid, by: "user", source: "unknown" } }, 156), "1.1 · 128.00 BPM · edited in MDMA");
  eq(gridReadout({ grid: { ...grid, by: null } }, 156), "1.1 · 128.00 BPM · rekordbox stick");
});

Deno.test("gridEdit: a nudge is ms by the count and direction, a revert has none; both carry the grid on screen as expect", () => {
  const grid = nodeGrid({ first: 156, bpm: 128 });
  const expect = { first_beat_ms: 156, bpm_hundredths: 12800, nano_bpm: 128_000_000_000, first_beat_ns: 156_000_000, beats_per_bar: 4, beat_one: 0 };
  eq(gridEdit({ grid: "nudge", dir: -1, n: 1, step: 1 }, grid), { op: "nudge", ms: -1, expect });
  eq(gridEdit({ grid: "nudge", dir: 1, n: 10, step: 1 }, grid), { op: "nudge", ms: 10, expect });
  eq(gridEdit({ grid: "revert" }, grid), { op: "revert", expect });
  // A bar or phrase start is at the cursor; the expectation names beat 1 as well as the anchor.
  eq(gridEdit({ grid: "bar" }, grid, 1234.4), { op: "bar", at_ms: 1234, expect });
  eq(gridEdit({ grid: "phrase" }, { ...grid, beat_one: 3 }, 5000), { op: "phrase", at_ms: 5000, expect: { ...expect, beat_one: 3 } });
  // A nudge key's step (1 ms, or 10 for the coarse one) multiplies the count: 5L is 50 ms.
  eq(gridEdit({ grid: "nudge", dir: 1, n: 5, step: 10 }, grid), { op: "nudge", ms: 50, expect });
  eq(gridEdit({ grid: "nudge", dir: -1, n: 1, step: 10 }, grid), { op: "nudge", ms: -10, expect });
  eq(gridEdit({ grid: "nudge", dir: -1, n: 3, step: 1 }, grid), { op: "nudge", ms: -3, expect });
  eq(gridEdit({ grid: "bar" }, null, 10), { op: "bar", at_ms: 10, expect: null });
  eq(gridEdit({ grid: "revert" }, null), { op: "revert", expect: null });
  eq(gridEdit({ move: "beat", dir: 1, n: 1 }, grid), null);
  eq(gridEdit("click", grid), null);
});

Deno.test("gridEdit: undo and redo name the grid and the cues on screen; the node reads its history, with words for both ends", () => {
  const grid = nodeGrid({ first: 156, bpm: 128 });
  const expect = { first_beat_ms: 156, bpm_hundredths: 12800, nano_bpm: 128_000_000_000, first_beat_ns: 156_000_000, beats_per_bar: 4, beat_one: 0 };
  const cues = [{ at_ms: 1234, kind: "hot", label: null, index: 0 }];
  eq(gridEdit({ grid: "undo" }, grid, 0, cues, []), { op: "undo", expect, seen: cues, sections: [] });
  eq(gridEdit({ grid: "redo" }, grid, 0, cues, []), { op: "redo", expect, seen: cues, sections: [] });
  eq(gridEdit({ grid: "undo" }, null, 0, [], []), { op: "undo", expect: null, seen: [], sections: [] });
  eq(editRequest({ grid: "undo" }, { grid, cues, sections: [] }, 10), { path: "grid", body: { op: "undo", expect, seen: cues, sections: [] } });
  // The phrase starts on screen ride along as their beats (#305 S1): an undo or redo is computed from them too.
  const sections = [{ beat: 48, at_ms: 22_656, kind: "drop" }, { beat: 112, at_ms: 52_656, kind: "outro" }];
  eq(gridEdit({ grid: "undo" }, grid, 0, cues, sections), { op: "undo", expect, seen: cues, sections: [{ beat: 48, kind: "drop" }, { beat: 112, kind: "outro" }] });
  eq(editRequest({ grid: "redo" }, { grid, cues, sections }, 10), { path: "grid", body: { op: "redo", expect, seen: cues, sections: [{ beat: 48, kind: "drop" }, { beat: 112, kind: "outro" }] } });
  eq(editRequest({ grid: "nudge", dir: 1, n: 1, step: 1 }, { grid, cues, sections }, 10), { path: "grid", body: { op: "nudge", ms: 1, expect } }); // only the history's ops say them
  eq(gridRefusal({ body: { reason: "nothing_to_undo" } }, { grid: "undo" }), "Nothing to undo");
  eq(gridRefusal({ body: { reason: "nothing_to_redo" } }, { grid: "redo" }), "Nothing to redo");
  eq(gridRefusal({ body: { reason: "grid_changed" } }, { grid: "undo" }), "The grid changed elsewhere; shown now");
  eq([gridEditWhat({ grid: "undo" }), gridEditWhat({ grid: "redo" })], ["undo the edit", "redo the edit"]);
});

Deno.test("editRequest: a grid key goes to the grid route, every cue key to the cue route echoing the cues shown", () => {
  const grid = nodeGrid({ first: 156, bpm: 128 });
  const expect = { first_beat_ms: 156, bpm_hundredths: 12800, nano_bpm: 128_000_000_000, first_beat_ns: 156_000_000, beats_per_bar: 4, beat_one: 0 };
  const cues = [{ at_ms: 1234, kind: "hot", label: "Drop", index: 0 }, { at_ms: 900, kind: "memory", label: null, index: null }, { at_ms: 2000, kind: "hot", label: null, index: 2 }];
  eq(editRequest({ grid: "nudge", dir: 1, n: 2, step: 1 }, { grid, cues }, 10), { path: "grid", body: { op: "nudge", ms: 2, expect } });
  // Every cue edit is one request: the op, the cursor (the node finds the beat) and the cues shown, echoed.
  eq(editRequest({ cue: "A" }, { grid, cues }, 3100.4), { path: "cue", body: { op: "hot", slot: 0, at_ms: 3100, seen: cues } });
  eq(editRequest({ cue: "C" }, { grid, cues }, 5), { path: "cue", body: { op: "hot", slot: 2, at_ms: 5, seen: cues } });
  eq(editRequest({ cue: "H" }, { grid, cues: [] }, 5), { path: "cue", body: { op: "hot", slot: 7, at_ms: 5, seen: [] } });
  eq(editRequest({ move: "beat", dir: 1, n: 1 }, { grid, cues }, 0), null);
  eq(editRequest({ cueEdit: "memory" }, { grid, cues }, 3100.4), { path: "cue", body: { op: "memory", at_ms: 3100, seen: cues } });
  // A delete names its target: the beat, the memory cue there, or a hot slot (the position is still sent).
  eq(editRequest({ cueEdit: "delete", target: "beat" }, { grid, cues: [] }, 5), { path: "cue", body: { op: "delete", target: "beat", at_ms: 5, seen: [] } });
  eq(editRequest({ cueEdit: "delete", target: "memory" }, { grid, cues }, 5), { path: "cue", body: { op: "delete", target: "memory", at_ms: 5, seen: cues } });
  eq(editRequest({ cueEdit: "delete", target: { hot: "A" } }, { grid, cues }, 7.2), { path: "cue", body: { op: "delete", target: { hot: 0 }, at_ms: 7, seen: cues } });
  eq(editRequest({ cueEdit: "delete", target: { hot: "H" } }, { grid, cues }, 7), { path: "cue", body: { op: "delete", target: { hot: 7 }, at_ms: 7, seen: cues } });
});

Deno.test("editRequest: a loop is the cue request with its end, to_ms, from the selection's start (at_ms); a point cue has none", () => {
  const grid = nodeGrid({ first: 156, bpm: 128 });
  const cues = [{ at_ms: 900, kind: "loop", label: null, index: null, end_ms: 2775 }];
  const loop = { fromMs: 1094.4, toMs: 2969.6 };
  eq(editRequest({ cueEdit: "memory", loop }, { grid, cues }, 2969.6), { path: "cue", body: { op: "memory", at_ms: 1094, to_ms: 2970, seen: cues } });
  eq(editRequest({ cue: "B", loop }, { grid, cues }, 2969.6), { path: "cue", body: { op: "hot", slot: 1, at_ms: 1094, to_ms: 2970, seen: cues } });
  eq(editRequest({ cueEdit: "memory" }, { grid, cues }, 2969.6), { path: "cue", body: { op: "memory", at_ms: 2970, seen: cues } });
});

Deno.test("a loop's words: what it is called, and why it was refused (a selection of no beats)", () => {
  const loop = { fromMs: 0, toMs: 500 };
  eq([gridEditWhat({ cueEdit: "memory", loop }), gridEditWhat({ cue: "C", loop })], ["set the memory loop", "set the hot loop"]);
  eq([gridRefusal({ body: { reason: "empty_loop" } }, { cueEdit: "memory", loop }), gridRefusal({ body: { reason: "empty_loop" } }, { cue: "C", loop })], [EMPTY_LOOP, EMPTY_LOOP]);
  eq(EMPTY_LOOP, "A loop needs at least one beat");
  eq(gridRefusal({ body: { reason: "no_grid" } }, { cue: "C", loop }), "No beat grid to set a cue on");
  // A page from before loops echoes a loop without its end: the node refuses it as stale.
  for (const effect of [{ cueEdit: "memory" }, { grid: "undo" }]) eq(gridRefusal({ body: { reason: "stale_page" } }, effect), "Reload the page: it was opened before loops");
});

Deno.test("loops: a memory loop (no pad) is visited by H and L like a memory cue; a hot loop (a pad) is jumped to by its letter and says it", () => {
  const cues = [
    { at_ms: 900, kind: "memory", label: null, index: null },
    { at_ms: 400, kind: "loop", label: null, index: null, end_ms: 800 },
    { at_ms: 1500, kind: "loop", label: null, index: 2, end_ms: 2500 },
  ];
  eq(memoryCues(cues), [400, 900]);
  eq([hotCueMs(cues, 2), jumpTarget(cues, null, "C")], [1500, 1500]);
  eq([cueText(cues[1]), cueText(cues[2])], ["L", "C"]);
  eq([cueOnTop(cues[0]), cueOnTop(cues[1]), cueOnTop(cues[2]), cueOnTop({ at_ms: 0, kind: "hot", label: null, index: 0 })], [false, false, true, true]);
});

Deno.test("scene: a loop is a span from its start to its end_ms, cut to the window, there while any of it is; its marker is at its start", () => {
  const cues = [
    { at_ms: -2000, kind: "loop", label: null, index: null, end_ms: 600 }, // starts before the window, ends in it
    { at_ms: 1600, kind: "loop", label: null, index: 0, end_ms: 9000 }, // a hot loop, runs on past it
    { at_ms: 1100, kind: "memory", label: null, index: null },
    { at_ms: 5000, kind: "loop", label: null, index: null, end_ms: 6000 }, // out of the window
  ];
  const scene = sceneOf({ win: viewWindow(1100, 4), widthPx: 2000, dpr: 2, durationMs: 50000, grid: NO_LINES, cues });
  eq(scene.cues, [
    { x: -550, kind: "loop", text: "L", top: false, span: { x: 0, endX: 750 } },
    { x: 1250, kind: "loop", text: "A", top: true, span: { x: 1250, endX: 2000 } },
    { x: 1000, kind: "memory", text: "", top: false },
  ]);
});

Deno.test("the words of mm and the d prefix: what they are called and why they were refused", () => {
  const [beat, memory, hotC] = [{ cueEdit: "delete", target: "beat" }, { cueEdit: "delete", target: "memory" }, { cueEdit: "delete", target: { hot: "C" } }];
  eq([gridEditWhat({ cueEdit: "memory" }), gridEditWhat(beat), gridEditWhat(memory), gridEditWhat(hotC)], ["set the memory cue", "delete your cue", "delete your memory cue", "delete your hot cue C"]);
  eq(gridRefusal({ body: { reason: "no_cue_here" } }, beat), "No cue of yours here");
  eq(gridRefusal({ body: { reason: "no_cue_here" } }, memory), "No memory cue of yours here");
  eq(gridRefusal({ body: { reason: "no_cue_here" } }, hotC), "No hot cue C of yours");
  eq(gridRefusal({ body: { reason: "cue_changed" } }, beat), "The cue changed elsewhere; shown now");
  eq(gridRefusal({ body: { reason: "no_grid" } }, { cueEdit: "memory" }), "No beat grid to set a cue on");
  eq(gridRefusal({ body: { reason: "no_grid" } }, beat), "No beat grid for cues");
  eq(changesGrid({ cueEdit: "memory" }), false);
});

Deno.test("a cue's words: what it is called, why it was refused, and a hot cue set does not restart a preview", () => {
  const cue = { cue: "A" };
  eq(gridEditWhat(cue), "set the hot cue");
  eq(gridRefusal({ body: { reason: "cue_changed" } }, cue), "The cue changed elsewhere; shown now");
  eq(gridRefusal({ body: { reason: "no_grid" } }, cue), "No beat grid to set a cue on");
  eq(gridRefusal({ body: { error: "boom" } }, cue), null);
  // The 409 carries the grid and the cues that show now, like a grid edit's.
  const cues = [{ at_ms: 3100, kind: "hot", label: null, index: 0 }];
  eq(editShown({ ok: false, error: { body: { reason: "cue_changed", grid: { first_beat_ms: 7 }, cues, sections: [] } } }), { unreadable: false, grid: { first_beat_ms: 7 }, cues, sections: [] });
  eq(changesGrid(cue), false);
  eq(changesGrid({ grid: "nudge", dir: 1, n: 1 }), true);
});

Deno.test("editShown: the grid and the cues the node says show after an edit, from a 200 or a 409", () => {
  const cues = [{ at_ms: 1234, kind: "hot", label: null, index: 0 }];
  eq(editShown({ ok: true, value: { grid: { first_beat_ms: 5 }, cues, sections: [] } }), { unreadable: false, grid: { first_beat_ms: 5 }, cues, sections: [] });
  eq(editShown({ ok: false, error: { body: { reason: "grid_changed", grid: { first_beat_ms: 7 }, cues, sections: [] } } }), { unreadable: false, grid: { first_beat_ms: 7 }, cues, sections: [] });
  eq(editShown({ ok: true, value: { grid: null, cues: [], sections: [] } }), { unreadable: false, grid: null, cues: [], sections: [] }); // no grid is a grid to draw
  eq(editShown({ ok: false, error: { body: { error: "boom" } } }).grid, undefined); // nothing to redraw
  eq(editShown({ ok: false, error: null }).grid, undefined);
  // Whose the cues are rides along on every answer (#250 C4), a 409's too.
  eq(editShown({ ok: true, value: { grid: null, cues: [], cue_owner: { by: "user" }, sections: [] } }).cue_owner, { by: "user" });
  eq(editShown({ ok: false, error: { body: { reason: "cue_changed", grid: null, cues: [], cue_owner: { by: "imported" }, sections: [] } } }).cue_owner, { by: "imported" });
});

Deno.test("gridRefusal: the words for each refusal of the node, none for others", () => {
  const nudge = { grid: "nudge", dir: 1, n: 1 };
  const revert = { grid: "revert" };
  eq(gridRefusal({ body: { reason: "grid_changed" } }, nudge), "The grid changed elsewhere; shown now");
  eq(gridRefusal({ body: { reason: "no_grid" } }, nudge), "No beat grid to shift");
  eq(gridRefusal({ body: { reason: "no_grid" } }, revert), "No beat grid to revert");
  eq(gridRefusal({ body: { reason: "nothing_beneath" } }, revert), "Nothing to revert to: this is the only grid");
  eq(gridRefusal({ body: { error: "boom" } }, nudge), null);
  eq(gridRefusal(null, nudge), null);
  eq([gridEditWhat(nudge), gridEditWhat(revert)], ["shift the grid", "revert the grid"]);
  // B (grid mode) makes the cursor's beat beat 1: bar 1, which has nothing to do with phrases (Ludwig 1858).
  eq([gridEditWhat({ grid: "bar" }), gridEditWhat({ grid: "phrase" })], ["set the bar start", "set bar 1"]);
  eq(gridRefusal({ body: { reason: "no_grid" } }, { grid: "bar" }), "No beat grid to set a start on");
  eq(gridRefusal({ body: { reason: "no_grid" } }, { grid: "phrase" }), "No beat grid to set bar 1 on");
});

/* ------------------------------------------------------------ your own phrases (#305 S1, Ludwig 1854, 1855, 1858) */

Deno.test("editRequest: place, remove and move go to the sections route, at the cursor, with the grid as expect and the starts on screen as beats", () => {
  const grid = nodeGrid({ first: 156, bpm: 128 });
  const expect = { first_beat_ms: 156, bpm_hundredths: 12800, nano_bpm: 128_000_000_000, first_beat_ns: 156_000_000, beats_per_bar: 4, beat_one: 0 };
  const cues = [{ at_ms: 1234, kind: "hot", label: null, index: 0 }];
  const sections = [{ beat: 48, at_ms: 22_656, kind: "drop" }];
  eq(editRequest({ sections: "place", kind: "intro" }, { grid, cues, sections }, 5_000.4), { path: "sections", body: { op: "place", at_ms: 5_000, kind: "intro", expect, sections: [{ beat: 48, kind: "drop" }] } });
  eq(editRequest({ sections: "remove" }, { grid, cues, sections }, 23_000), { path: "sections", body: { op: "remove", at_ms: 23_000, expect, sections: [{ beat: 48, kind: "drop" }] } });
  eq(editRequest({ sections: "tail", dir: 1, n: 4 }, { grid, cues, sections }, 5_000.4), { path: "sections", body: { op: "tail", at_ms: 5_000, bars: 4, expect, sections: [{ beat: 48, kind: "drop" }] } });
  eq(editRequest({ sections: "tail", dir: -1, n: 1 }, { grid, cues, sections }, 30_000), { path: "sections", body: { op: "tail", at_ms: 30_000, bars: -1, expect, sections: [{ beat: 48, kind: "drop" }] } });
  eq(editRequest({ sections: "tail", dir: 1, n: 1 }, { grid: null, cues: [], sections: [] }, 0).body, { op: "tail", at_ms: 0, bars: 1, expect: null, sections: [] });
  for (const e of [{ sections: "place", kind: "drop" }, { sections: "remove" }, { sections: "tail", dir: 1, n: 1 }]) eq(changesGrid(e), false); // no beat moves: a click hears nothing new
});

Deno.test("a phrase edit's words: what it is called, and why the node refused it", () => {
  const move = { sections: "tail", dir: 1, n: 4 };
  const back = { sections: "tail", dir: -1, n: 1 };
  const place = { sections: "place", kind: "breakdown" };
  const remove = { sections: "remove" };
  eq([gridEditWhat(move), gridEditWhat(back), gridEditWhat(place), gridEditWhat(remove)], ["move the next phrase's start", "move the next phrase's start", "place the Breakdown start", "remove the phrase's start"]);
  eq(gridRefusal({ body: { reason: "would_cross" } }, move), "That would move the next phrase's start onto or past the start after it, or past the track's end");
  eq(gridRefusal({ body: { reason: "would_cross" } }, back), "That would move the next phrase's start onto or before the start before it, or before the track's start");
  eq(gridRefusal({ body: { reason: "no_next_start" } }, move), "No phrase starts after the cursor");
  eq(gridRefusal({ body: { reason: "no_phrase" } }, remove), "The cursor isn't in a phrase of yours");
  eq(gridRefusal({ body: { reason: "no_length" } }, move), "The track's length isn't known yet, so its phrases can't be moved");
  for (const e of [move, place, remove]) eq(gridRefusal({ body: { reason: "no_grid" } }, e), "No beat grid for phrases");
  eq(gridRefusal({ body: { reason: "sections_changed" } }, place), "The phrases changed elsewhere; shown now");
  eq(gridRefusal({ body: { reason: "grid_changed" } }, back), "The grid changed elsewhere; shown now");
  // Reasons of the earlier model are gone: the generic words say them.
  for (const reason of ["bar_one", "no_phrase_end"]) eq(gridRefusal({ body: { reason } }, move), null);
});

Deno.test("the phrase types: seven, each with its letter after p and its name", () => {
  eq(PHRASE_KINDS.map((k) => [k.key, k.kind, k.name]), [["i", "intro", "Intro"], ["u", "buildup", "Buildup"], ["k", "breakdown", "Breakdown"], ["d", "drop", "Drop"], ["m", "main", "Main"], ["b", "break", "Break"], ["o", "outro", "Outro"]]);
});

Deno.test("phraseSpans: each phrase runs from its start to the next start or the track's end; nothing before the first", () => {
  const sections = [{ beat: 32, at_ms: 16_000, kind: "intro" }, { beat: 96, at_ms: 48_000, kind: "drop" }];
  eq(phraseSpans(sections, 240_000), [{ fromMs: 16_000, toMs: 48_000, kind: "intro", name: "Intro" }, { fromMs: 48_000, toMs: 240_000, kind: "drop", name: "Drop" }]);
  eq(phraseSpans([], 240_000), []);
});

Deno.test("scene: a phrase is a band cut to the window with its type, and its name sits at its start when that is in the window", () => {
  const phrases = phraseSpans([{ beat: 2, at_ms: 1_000, kind: "drop" }, { beat: 8, at_ms: 4_000, kind: "outro" }], 5_000);
  const at = (cursorMs) => sceneOf({ win: viewWindow(cursorMs, 4), widthPx: 2000, dpr: 2, durationMs: 5000, grid: NO_LINES, cues: [], phrases }).phrases;
  // The window is -900..3100 ms over 2000 px: half a px per ms.
  eq(at(1100), [{ x: 950, endX: 2000, kind: "drop", name: "Drop", labelX: 950 }]);
  eq(at(3900).map((p) => [p.kind, p.labelX === null]), [["drop", true], ["outro", false]]);
  eq(sceneOf({ win: viewWindow(1100, 4), widthPx: 2000, dpr: 2, durationMs: 5000, grid: NO_LINES, cues: [] }).phrases, []);
});

Deno.test("phraseSpans: starts before the track (a large nudge) are cut to it; a phrase that lies wholly before it is no phrase on screen", () => {
  const sections = [{ beat: 0, at_ms: -3_000, kind: "intro" }, { beat: 2, at_ms: -1_000, kind: "buildup" }, { beat: 8, at_ms: 2_000, kind: "drop" }];
  eq(phraseSpans(sections, 5_000), [{ fromMs: 0, toMs: 2_000, kind: "buildup", name: "Buildup" }, { fromMs: 2_000, toMs: 5_000, kind: "drop", name: "Drop" }]);
  // Nor past the end: a start the track does not reach has no span, and the one before it runs to the end.
  eq(phraseSpans([{ beat: 0, at_ms: 1_000, kind: "main" }, { beat: 40, at_ms: 6_000, kind: "outro" }], 5_000), [{ fromMs: 1_000, toMs: 5_000, kind: "main", name: "Main" }]);
});

Deno.test("scene: of two phrases before the track only the one that reaches into it is drawn, from where the track starts, its name there", () => {
  const phrases = phraseSpans([{ beat: 0, at_ms: -3_000, kind: "intro" }, { beat: 2, at_ms: -120, kind: "buildup" }, { beat: 8, at_ms: 4_000, kind: "drop" }], 5_000);
  // The window -900..3100 ms over 2000 px: the track starts at 450 px. Nothing is drawn before it.
  eq(sceneOf({ win: viewWindow(1100, 4), widthPx: 2000, dpr: 2, durationMs: 5000, grid: NO_LINES, cues: [], phrases }).phrases, [{ x: 450, endX: 2000, kind: "buildup", name: "Buildup", labelX: 450 }]);
});

Deno.test("editShown: the phrase starts the node says show after an edit ride along, from a 200 or a 409", () => {
  const sections = [{ beat: 48, at_ms: 24_000 }];
  eq(editShown({ ok: true, value: { grid: null, cues: [], sections } }).sections, sections);
  eq(editShown({ ok: false, error: { body: { reason: "sections_changed", grid: null, cues: [], sections } } }).sections, sections);
  eq(editShown({ ok: false, error: null }).sections, undefined);
});

Deno.test("editCall: a refusal is said in its own words, but one that can't be read (a 409 without sections) is left to the editor, which says it once", () => {
  const move = { sections: "tail", dir: 1, n: 1 };
  const opts = editCall(move, false);
  const conflict = { status: 409, body: { reason: "sections_changed", grid: null, cues: [], sections: [] } };
  const unread = { status: 409, body: { reason: "sections_changed", grid: null, cues: [] } };
  eq([opts.reasons(conflict), opts.ignore(conflict)], ["The phrases changed elsewhere; shown now", false]);
  eq(opts.ignore(unread), true);
  eq([opts.ignore({ status: 422, body: { reason: "would_cross" } }), opts.ignore({ status: 0, body: { error: "offline" } })], [false, false]); // nothing to show: said as before
  eq(editCall({ cueEdit: "delete", target: "beat" }, true).reasons({ body: { reason: "no_cue_here" } }), "No cue of yours here: these cues are rekordbox's; y makes them yours");
});

Deno.test("editShown: an answer with something to show but no sections can't be read; never no starts (every reply carries them)", () => {
  const cues = [{ at_ms: 1234, kind: "hot", label: null, index: 0 }];
  eq(editShown({ ok: true, value: { grid: { first_beat_ms: 5 }, cues } }), { unreadable: true });
  eq(editShown({ ok: true, value: { grid: null, cues: [] } }), { unreadable: true });
  eq(editShown({ ok: false, error: { body: { reason: "sections_changed", grid: { first_beat_ms: 7 }, cues } } }), { unreadable: true });
  eq(editShown({ ok: true, value: { grid: null, cues: [], sections: null } }), { unreadable: true });
  // Read: what shows, with the starts. A refusal with nothing to show has nothing to read.
  eq(editShown({ ok: true, value: { grid: null, cues: [], sections: [] } }).unreadable, false);
  eq(editShown({ ok: false, error: { body: { reason: "would_cross" } } }), { unreadable: false, grid: undefined, cues: undefined, cue_owner: undefined, sections: undefined });
});

Deno.test("barBeat: with beat 1 off the anchor the node's first_beat_number counts from beat 1, so the readout is 1.1 on it", () => {
  // Beats every 500 ms from 100; beat 1 on lattice index 3 (1600 ms): the first line (100) is 3 beats before it.
  const grid = { bpm: 120, beats_per_bar: 4, beat_one: 3, beats_ms: [100, 600, 1100, 1600, 2100, 2600, 3100, 3600, 4100], first_beat_number: -3 };
  eq([100, 1100, 1600, 2100, 3600, 4100].map((ms) => barBeat(ms, grid)), ["0.2", "0.4", "1.1", "1.2", "2.1", "2.2"]);
});

Deno.test("restartAfterEdit: a playing preview starts again after a grid edit only when the click is on", () => {
  eq(restartAfterEdit({ click: true, mine: true, previewing: false }), true);
  eq(restartAfterEdit({ click: true, mine: false, previewing: true }), true);
  eq(restartAfterEdit({ click: true, mine: false, previewing: false }), false); // nothing plays
  eq(restartAfterEdit({ click: false, mine: true, previewing: true }), false); // nothing audible changed
});

Deno.test("scene: beat 1 is placed when it is in the window, else not at all", () => {
  const at = (beat_one_ms) => sceneOf({ win: viewWindow(1100, 4), widthPx: 2000, dpr: 2, durationMs: 5000, grid: { ...NO_LINES, beat_one_ms }, cues: [] }).beatOne;
  eq(at(1600), { x: 1250 });
  eq(at(30000), null); // out of the window
  eq(at(null), null); // no grid
  eq(at(undefined), null);
});

Deno.test("preview intent: Space starts when nothing previews, pauses a preview that plays and resumes one that is paused", () => {
  const d = (mine, previewing, paused) => previewDecision({ mine, previewing, paused, pending: false }, "toggle");
  eq([d(false, false, false), d(true, true, false), d(false, true, false)], ["start", "pause", "pause"]); // a preview from a list is paused too
  eq([d(true, true, true), d(false, true, true)], ["resume", "resume"]);
  eq(d(true, false, false), "start"); // ours once, but the node says nothing previews now: start again
});

Deno.test("preview intent: while a Space request is out (start, pause or resume) another Space does nothing", () => {
  for (const mine of [false, true]) for (const previewing of [false, true]) for (const paused of [false, true]) eq(previewDecision({ mine, previewing, paused, pending: true }, "toggle"), "none");
  eq(previewDecision({ mine: true, previewing: false, paused: false, pending: true }, "close"), "stop"); // leaving is not a Space
});

Deno.test("afterPause: the node's paused answer moves the cursor there and keeps where it was for ''", () => {
  const paused = { state: "paused", now: "h1", preview: { back_to: null }, position: { hash: "h1", position_ms: 52000 } };
  const at = afterPause({ cursorMs: 1000, back: null }, paused, "h1");
  eq(at, { cursorMs: 52000, back: 1000 });
  eq(jumpTarget(CUES, at.back, "back"), 1000);
  eq(jumpTo(at.cursorMs, jumpTarget(CUES, at.back, "back")), { cursorMs: 1000, back: 52000 });
});

Deno.test("afterPause: an answer that is still playing (the pause was replaced or refused), or a position of another track, changes nothing", () => {
  const before = { cursorMs: 1000, back: 7 };
  const playing = { state: "playing", now: "h1", preview: { back_to: null }, position: { hash: "h1", position_ms: 52000 } };
  eq(afterPause(before, playing, "h1"), before);
  const other = { ...playing, state: "paused", position: { hash: "h2", position_ms: 52000 } };
  eq(afterPause(before, other, "h1"), before);
  eq(afterPause(before, { ...other, position: null }, "h1"), before);
  eq(afterPause(before, { ...playing, state: "paused", now: "h2", position: { hash: "h1", position_ms: 5 } }, "h1"), before); // not this track's preview
});

Deno.test("preview intent: leaving stops only what the editor started (even before the node has answered); a preview from a list plays on", () => {
  const d = (mine, previewing) => previewDecision({ mine, previewing, paused: false }, "close");
  eq([d(false, false), d(true, false), d(false, true), d(true, true)], ["none", "stop", "none", "stop"]);
});

Deno.test("preview intent: after the start's answer the editor owns the preview only while the node says it plays", () => {
  const a = (mine, ok, previewing) => afterStart({ mine, ok, previewing });
  eq(a(true, true, true), { mine: true, confirmed: true });
  eq(a(true, true, false), { mine: false, confirmed: false }); // accepted but already gone or replaced: not ours to stop
  eq(a(true, false, false), { mine: false, confirmed: false }); // refused
  eq(a(false, true, true), { mine: false, confirmed: false }); // stopped before the answer: unchanged
  eq(a(false, true, false), { mine: false, confirmed: false });
});

Deno.test("click: c flips the metronome, and restarts the preview only when one plays (the editor's or the node's)", () => {
  const c = (click, mine, previewing) => toggleClick({ click, mine, previewing, hasGrid: true });
  eq(c(false, false, false), { click: true, restart: false, refused: false }); // nothing plays: only the setting changes
  eq(c(true, false, false), { click: false, restart: false, refused: false });
  eq(c(false, true, false), { click: true, restart: true, refused: false }); // started, the node has not answered yet
  eq(c(false, false, true), { click: true, restart: true, refused: false });
  eq(c(true, true, true), { click: false, restart: true, refused: false }); // off again: restarts without the click
});

Deno.test("click: toggling twice is the setting it was", () => {
  const once = toggleClick({ click: false, mine: false, previewing: false, hasGrid: true });
  eq(toggleClick({ ...once, mine: false, previewing: false, hasGrid: true }).click, false);
});

Deno.test("click: on a track with no grid c is refused and changes nothing, even with a preview playing; off is always allowed", () => {
  eq(toggleClick({ click: false, mine: true, previewing: true, hasGrid: false }), { click: false, restart: false, refused: true });
  eq(toggleClick({ click: true, mine: true, previewing: true, hasGrid: false }), { click: false, restart: true, refused: false });
  eq(NO_GRID_FOR_CLICK, "No beat grid to click along with");
});

Deno.test("playhead: the preview's position while this track is the one previewing, else none", () => {
  const player = (now, preview) => ({ now, preview });
  eq(playheadMs(player("a", { back_to: null }), "a", 4200), 4200);
  eq(playheadMs(player("a", null), "a", 4200), null); // playing, not previewing
  eq(playheadMs(player("b", { back_to: null }), "a", 4200), null); // another track previews
  eq(playheadMs(null, "a", 4200), null);
  eq(playheadMs(player("a", { back_to: null }), "a", null), null); // previewing, but the node has not said where
});

Deno.test("smoothPlayhead: the first frame is the prediction; no target draws nothing", () => {
  eq(smoothPlayhead(null, 5000, 16), { shown: 5000, target: 5000 });
  eq(smoothPlayhead({ shown: 5000, target: 5000 }, null, 16), null);
});

Deno.test("smoothPlayhead: follows a target that advances at the clock's pace exactly", () => {
  let s = { shown: 5000, target: 5000 };
  for (let i = 1; i <= 50; i++) s = smoothPlayhead(s, 5000 + i * 16, 16);
  eq(s, { shown: 5800, target: 5800 });
});

Deno.test("smoothPlayhead: a correction from a new node position eases in, never a jump, and converges", () => {
  let s = { shown: 5016, target: 5016 };
  const before = s.shown;
  let target = 4932; // the node says we are 100 ms ahead (the clock was 84 behind after its own 16 ms)
  s = smoothPlayhead(s, target, 16);
  eq(Math.abs(s.shown - before) < 20, true); // moved a frame's worth, not by the 84 ms
  for (let i = 0; i < 100; i++) {
    target += 16;
    s = smoothPlayhead(s, target, 16);
  }
  eq(Math.abs(s.shown - target) < 1, true);
  let ahead = { shown: 5000, target: 5000 }; // and a clock that is behind: the head moves on at most the frame's time plus its share
  ahead = smoothPlayhead(ahead, 5116, 16);
  eq(ahead.shown > 5016 && ahead.shown < 5116, true);
});

Deno.test("smoothPlayhead: a frozen target (paused or stalled) stops the head on it within about a time constant", () => {
  let s = { shown: 5100, target: 5000 }; // the head was 100 ms ahead of where the clock froze
  for (let i = 0; i < 10; i++) s = smoothPlayhead(s, 5000, 16);
  eq(s.shown - 5000 < 100 * Math.exp(-0.8) + 1, true); // 160 ms: about one tau
  for (let i = 0; i < 50; i++) s = smoothPlayhead(s, 5000, 16);
  eq(Math.abs(s.shown - 5000) < 1, true);
});

Deno.test("smoothPlayhead: a big difference (seek, restart) snaps, and so does a long gap between frames", () => {
  eq(smoothPlayhead({ shown: 5000, target: 5000 }, 60000, 16).shown, 60000);
  eq(smoothPlayhead({ shown: 60000, target: 60000 }, 0, 16).shown, 0);
  eq(smoothPlayhead({ shown: 5100, target: 5000 }, 5000, 100000).shown, 5000); // a hidden tab
});

Deno.test("windowOf: centred on the view's centre, nothing else", () => {
  eq(windowOf({ viewMs: 5000, zoomSec: 4 }), viewWindow(5000, 4));
  eq(windowOf({ viewMs: 0, zoomSec: 4 }), viewWindow(0, 4));
});

Deno.test("followPlayhead: only a playing preview writes the view's centre", () => {
  eq(followPlayhead(30000, 10000, true), 10000);
  eq(followPlayhead(30000, 10000, false), 30000); // paused: a seek that lands late does not undo a scroll
  eq(followPlayhead(30000, null, true), 30000);
  eq(followPlayhead(30000, undefined, false), 30000);
});

/** The editor's view state: viewMs is the one centre; scrolls write it, the playhead only while it plays (editorApp.ts does the same). */
function scrolling() {
  const s = { cursorMs: 10000, viewMs: 10000, head: /** @type {number | null} */ (10000), playing: false, wheel: NO_WHEEL };
  const centre = () => s.viewMs;
  const rect = () => overviewRect(windowOf({ viewMs: s.viewMs, zoomSec: 16 }), 200000);
  const wheel = (deltaY) => {
    const out = wheelStep(s.wheel, { ...TICK, deltaY, baseMs: centre(), durationMs: 200000 });
    s.wheel = out.state;
    s.cursorMs = s.viewMs = out.scrubTo;
  };
  const idle = () => (s.wheel = wheelStep(s.wheel, { type: "idle" }).state);
  const playhead = (ms) => {
    s.head = ms;
    s.viewMs = followPlayhead(s.viewMs, ms, s.playing);
  };
  return { s, centre, rect, wheel, idle, playhead };
}

Deno.test("scroll: wheel gestures in a row accumulate and leave the original window", () => {
  const v = scrolling();
  for (let i = 0; i < 5; i++) {
    v.wheel(100); // +1600 ms
    v.idle();
  }
  eq(v.centre(), 18000);
  eq(v.rect(), { from_ms: 10000, to_ms: 26000 });
});

Deno.test("scroll: the overview box is the zoom view's range after each scroll", () => {
  const v = scrolling();
  for (let i = 1; i <= 4; i++) {
    v.wheel(100);
    v.idle();
    eq(v.rect(), overviewRect(viewWindow(10000 + 1600 * i, 16), 200000));
  }
});

Deno.test("scroll: a wheel after a drag continues from the drag's end", () => {
  const v = scrolling();
  const [, { scrubTo }] = gesture([{ type: "down", x: 500, baseMs: v.centre() }, move(400)]); // 10000 + 1600
  v.s.cursorMs = v.s.viewMs = scrubTo;
  eq(v.centre(), 11600);
  v.wheel(100);
  eq(v.centre(), 13200);
  eq(v.rect(), overviewRect(viewWindow(13200, 16), 200000));
});

Deno.test("scroll: while playing the view follows the playhead", () => {
  const v = scrolling();
  v.s.playing = true;
  v.playhead(10500);
  v.playhead(11000);
  eq(v.centre(), 11000);
  eq(v.rect(), overviewRect(viewWindow(11000, 16), 200000));
});

Deno.test("scroll: while paused a late playhead update does not move the view", () => {
  const v = scrolling(); // paused
  v.wheel(100);
  v.idle();
  v.playhead(10000); // the seek has not landed, or lands late
  v.playhead(11600);
  eq(v.centre(), 11600);
  v.wheel(100);
  v.playhead(10000);
  eq(v.centre(), 13200);
  v.idle();
  v.wheel(100); // the next gesture continues from the scroll, not from the playhead
  eq(v.centre(), 14800);
});

Deno.test("scene: the cursor is placed where it is in the window, and not when the view follows a playhead away from it", () => {
  const at = (centre, cursorMs) => sceneOf({ win: viewWindow(centre, 4), widthPx: 2000, dpr: 2, durationMs: 50000, grid: NO_LINES, cues: [], cursorMs }).cursor;
  eq(at(1100, 1100), { x: 1000 }); // not previewing: the middle, as before
  eq(at(9000, 1100), null); // the view follows the playhead far from the cursor
  eq(at(1500, 1100)?.x < 1000, true);
});

/* ------------------------------------------------------------ rekordbox's cues become yours (#250 C4 S3) */

const IMPORTED = { by: "imported" };
const ADOPTED = { by: "user", from: "rekordbox", at_ms: Date.UTC(2026, 11, 28, 12) };
const HOT_B = [{ at_ms: 1000, kind: "hot", label: null, index: 1 }];

Deno.test("adopt and revert go to the cue route with only the op and the cues seen", () => {
  const shown = { grid: null, cues: HOT_B };
  eq(editRequest({ cueEdit: "adopt" }, shown, 1234), { path: "cue", body: { op: "adopt", seen: HOT_B } });
  eq(editRequest({ cueEdit: "revert" }, shown, 1234), { path: "cue", body: { op: "revert", seen: HOT_B } });
  eq([changesGrid({ cueEdit: "adopt" }), changesGrid({ cueEdit: "revert" })], [false, false]);
  eq([gridEditWhat({ cueEdit: "adopt" }), gridEditWhat({ cueEdit: "revert" })], ["make the cues yours", "go back to rekordbox's cues"]);
});

Deno.test("the offer shows on imported cues, the revert on adopted ones; neither on a node that does not say", () => {
  eq([adoptable({ cue_owner: IMPORTED, cues: HOT_B }), adoptable({ cue_owner: IMPORTED, cues: [] }), adoptable({ cue_owner: ADOPTED, cues: HOT_B }), adoptable({ cues: HOT_B })], [true, false, false, false]);
  eq([adopted({ cue_owner: ADOPTED, cues: [] }), adopted({ cue_owner: { by: "user" }, cues: HOT_B }), adopted({ cue_owner: IMPORTED, cues: HOT_B }), adopted({ cues: [] })], [true, false, false, false]);
});

Deno.test("the readout says whose the cues are and where yours came from, on the day of the time zone given", () => {
  eq(cueOwnerText({ cue_owner: IMPORTED, cues: HOT_B }, "UTC"), "cues: rekordbox's");
  eq(cueOwnerText({ cue_owner: ADOPTED, cues: HOT_B }, "UTC"), "cues: yours, from rekordbox · 28 Dec");
  eq(cueOwnerText({ cue_owner: { ...ADOPTED, at_ms: Date.UTC(2026, 8, 3, 12) }, cues: [] }, "UTC"), "cues: yours, from rekordbox · 3 Sep");
  // Late on the 28th in UTC is the 29th in Kiritimati (UTC+14): the viewer's own day.
  const late = { cue_owner: { ...ADOPTED, at_ms: Date.UTC(2026, 11, 28, 23, 30) }, cues: [] };
  eq([cueOwnerText(late, "UTC"), cueOwnerText(late, "Pacific/Kiritimati")], ["cues: yours, from rekordbox · 28 Dec", "cues: yours, from rekordbox · 29 Dec"]);
  eq(cueOwnerText({ cue_owner: { by: "user" }, cues: HOT_B }, "UTC"), "cues: yours");
  eq([cueOwnerText({ cue_owner: IMPORTED, cues: [] }), cueOwnerText({ cues: HOT_B })], ["", ""]); // no cues, or a node that does not say
});

Deno.test("an adopt or a revert refused says why in plain words; a refused delete of rekordbox's cue says how to make it yours", () => {
  const [adopt, revert] = [{ cueEdit: "adopt" }, { cueEdit: "revert" }];
  eq(gridRefusal({ body: { reason: "nothing_to_adopt" } }, adopt), "No rekordbox cues to make yours");
  eq(gridRefusal({ body: { reason: "not_rekordbox" } }, adopt), "These cues aren't all rekordbox's, so they can't be adopted");
  eq(gridRefusal({ body: { reason: "no_grid" } }, adopt), "No beat grid for cues");
  eq(gridRefusal({ body: { reason: "not_adopted" } }, revert), NOT_ADOPTED);
  eq(gridRefusal({ body: { reason: "cue_changed" } }, adopt), "The cue changed elsewhere; shown now");
  const hotB = { cueEdit: "delete", target: { hot: "B" } };
  eq(gridRefusal({ body: { reason: "no_cue_here" } }, hotB, true), `No hot cue B of yours: these cues are rekordbox's; ${ADOPT_KEY} makes them yours`);
  eq(gridRefusal({ body: { reason: "no_cue_here" } }, hotB, false), "No hot cue B of yours");
  eq(ADOPT_KEY, "y");
});

Deno.test("a delete refused for no cue of yours names y only when a cue not yours shows where it aimed", () => {
  const shown = { grid: { beats_ms: [0, 500, 1000, 1500] }, cues: [{ at_ms: 1013, kind: "hot", label: null, index: 1 }, { at_ms: 488, kind: "memory", label: null, index: null }] };
  const del = (target) => ({ cueEdit: "delete", target });
  // The node said none of yours is there, so a cue that shows there is someone else's (rekordbox's).
  eq([theirsAt(del({ hot: "B" }), shown, 0), theirsAt(del({ hot: "C" }), shown, 0)], [true, false]); // a slot, wherever it is
  eq([theirsAt(del("beat"), shown, 1000), theirsAt(del("beat"), shown, 1500)], [true, false]); // rekordbox's cue a few ms off the beat
  eq([theirsAt(del("memory"), shown, 500), theirsAt(del("memory"), shown, 1000)], [true, false]); // a hot cue is no memory cue
  eq(theirsAt({ cue: "B" }, shown, 0), false); // not a delete
});

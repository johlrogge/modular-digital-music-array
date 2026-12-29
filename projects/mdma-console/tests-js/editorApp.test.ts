/// <reference lib="deno.ns" />
// Deno.test's types; deno.json leaves deno.ns out so browser code can't use Deno
// The beat grid editor's App (editorApp.ts, #262 S2c) as data: each action's state and effects, with no page. The
// page's side (the shell performing the effects) is editorPage.test.ts's.
import { assertEquals } from "./fakeNode.ts";
import type { ApiGrid, ApiTimeline } from "../types/api.d.ts";

const { edInitial, edUpdate, footOf, footUpdate } = await import("../static/js/editorApp.ts");
type State = ReturnType<typeof edInitial>["state"];
type Action = Parameters<typeof edUpdate>[1];

const grid = (first = 0): ApiGrid => ({
  bpm: 120, bpm_hundredths: 12_000, beats_per_bar: 4, first_beat_ms: first, nano_bpm: 120_000_000_000, first_beat_ns: first * 1_000_000, beat_one: 0, beat_one_ms: first, first_beat_number: 0, by: "rekordbox", source: "rekordbox_stick",
  beats_ms: Array.from({ length: 480 }, (_, i) => first + i * 500),
  bars_ms: Array.from({ length: 120 }, (_, i) => first + i * 2_000),
  phrases_ms: Array.from({ length: 15 }, (_, i) => first + i * 16_000),
});
const TIMELINE: ApiTimeline = { duration_ms: 240_000, cues: [], grid: grid(), sections: [] };
const IDLE = { previewing: false, paused: false };
const PLAYING = { previewing: true, paused: false };

/** Each action in turn from `s`: the last state, and every effect's type in order. */
function run(s: State, ...actions: Action[]) {
  const types: string[] = [];
  let effects: readonly { type: string }[] = [];
  for (const a of actions) {
    const out = edUpdate(s, a);
    s = out.state;
    effects = out.effects;
    types.push(...out.effects.map((e) => e.type));
  }
  return { s, types, last: effects as readonly Record<string, unknown>[] };
}
const key = (k: string): Action => ({ type: "key", press: { key: k, shift: k !== k.toLowerCase(), step: 8 } });
const keys = (ks: string) => [...ks].map(key);
/** The editor opened on a track with a grid (or `timeline`), loaded, the player as `player` says. */
function loaded(timeline: ApiTimeline = TIMELINE, player = IDLE): State {
  const init = edInitial("sha256:a", "Alpha", 16, player);
  return edUpdate(init.state, { type: "loaded", data: timeline, spec: { meta: null }, profile: null }).state;
}
const cursor = (s: State) => (typeof s.load === "object" ? s.load.cursorMs : null);

Deno.test("it starts loading; the timeline loaded mounts the views, then paints them and draws the foot", () => {
  const init = edInitial("sha256:a", "Alpha", 16, IDLE);
  const out = edUpdate(init.state, { type: "loaded", data: TIMELINE, spec: { meta: null }, profile: null });
  assertEquals([init.state.load, init.effects, out.effects.map((e) => e.type), cursor(out.state)], ["loading", [{ type: "load" }], ["views", "paint", "foot"], 0]);
  assertEquals(edUpdate(init.state, { type: "failed" }).state.load, "failed");
});

Deno.test("before the timeline is in, a move is taken and does nothing; Esc still leaves, holding the Esc", () => {
  const { state } = edInitial("sha256:a", "Alpha", 16, IDLE);
  assertEquals(run(state, key("j")).types, ["taken"]);
  assertEquals(run(state, key("Escape")).last, [{ type: "taken" }, { type: "close", follow: true, hold: true }]);
  assertEquals(run(state, key("Shift")).types, []); // not the editor's: its default stays
});

Deno.test("ml likes the editor's track, loaded or not; ma sets nothing and says the slots are A-H", () => {
  const taken = (out: ReturnType<typeof run>) => out.last.filter((e) => e.type !== "foot");
  assertEquals(taken(run(loaded(), ...keys("ml"))), [{ type: "taken" }, { type: "like" }]);
  assertEquals(taken(run(edInitial("sha256:a", "Alpha", 16, IDLE).state, ...keys("ml"))), [{ type: "taken" }, { type: "like" }]);
  const refused = run(loaded(), ...keys("ma"));
  assertEquals([refused.types.includes("send"), taken(refused)], [false, [{ type: "taken" }, { type: "toast", text: "Hot cues are A-H" }]]);
  assertEquals(run(loaded(), ...keys("mA")).types.includes("send"), true);
  // Before the timeline is in, a refusal is still said, never dropped.
  assertEquals(taken(run(edInitial("sha256:a", "Alpha", 16, IDLE).state, ...keys("ma"))), [{ type: "taken" }, { type: "toast", text: "Hot cues are A-H" }]);
});

Deno.test("a move goes to the line and paints; without a preview of its own it seeks nothing", () => {
  const { s, types } = run(loaded(), key("K"));
  assertEquals([cursor(s), types], [2_000, ["taken", "paint"]]);
  assertEquals(run(loaded(), key("j")).last, [{ type: "taken" }, { type: "toast", text: "No more that way" }]);
});

/**
 * A grid like Gloria's on stage2 (130 BPM): the beat before 0 is at -1.15 ms and is not listed, so the first listed
 * beat is at 460 ms; the first bar and phrase line is on the 4th listed beat (a phrase may start on any beat).
 */
const BEAT_130 = 60_000 / 130;
const gloriaBeat = (i: number) => Math.round(-1.15 + (i + 1) * BEAT_130);
const GLORIA: ApiTimeline = {
  duration_ms: 240_000,
  cues: [], sections: [],
  grid: {
    ...grid(460), bpm: 130, bpm_hundredths: 13_000, nano_bpm: 130_000_000_000,
    beats_ms: Array.from({ length: 500 }, (_, i) => gloriaBeat(i)), // the last at 230 768 ms, short of the end
    bars_ms: Array.from({ length: 125 }, (_, i) => gloriaBeat(3 + 4 * i)),
    phrases_ms: Array.from({ length: 15 }, (_, i) => gloriaBeat(3 + 32 * i)),
  },
};
const at = (ms: number): Action => ({ type: "scroll", ms });
const press = (k: string): Action => ({ type: "key", press: { key: k, step: 8 } });

Deno.test("stepping back with no line before the cursor goes to the start of the track (0:00), and only there says no more (#250, Ludwig 1779)", () => {
  const g = GLORIA.grid!;
  assertEquals([g.beats_ms[0], g.beats_ms[1], g.bars_ms[0]], [460, 922, 1_845]);
  const beats = run(loaded(GLORIA), at(922), key("j"), key("j"));
  assertEquals([cursor(beats.s), beats.types.filter((t) => t === "toast")], [0, []]);
  assertEquals(run(beats.s, key("j")).last, [{ type: "taken" }, { type: "toast", text: "No more that way" }]);
  for (const k of ["J", "h"]) {
    assertEquals([k, "from the first line", cursor(run(loaded(GLORIA), at(1_845), key(k)).s)], [k, "from the first line", 0]);
    assertEquals([k, "from before it", cursor(run(loaded(GLORIA), at(1_000), key(k)).s)], [k, "from before it", 0]);
  }
  // A count runs out at the start; so do the transport keys (n beats, a bar, a phrase).
  assertEquals(cursor(run(loaded(GLORIA), at(1_384), ...keys("4j")).s), 0);
  for (const k of ["ArrowLeft", "PageUp"]) assertEquals([k, cursor(run(loaded(GLORIA), at(1_384), press(k)).s)], [k, 0]);
  assertEquals(cursor(run(loaded(GLORIA), at(1_384), { type: "key", press: { key: "ArrowLeft", shift: true, step: 8 } }).s), 0); // Shift+←, a bar
});

Deno.test("stepping beats forward past the last listed beat goes to the end of the track, as the deck's beat steps do; a bar or phrase stays, as the deck's does", () => {
  const last = GLORIA.grid!.beats_ms.at(-1)!;
  const end = run(loaded(GLORIA), at(last), key("k"));
  assertEquals([cursor(end.s), end.types.includes("toast")], [240_000, false]);
  assertEquals(run(end.s, key("k")).last, [{ type: "taken" }, { type: "toast", text: "No more that way" }]);
  assertEquals(cursor(run(loaded(GLORIA), at(last), press("ArrowRight")).s), 240_000);
  const bar = run(loaded(GLORIA), at(GLORIA.grid!.bars_ms.at(-1)!), key("K"));
  assertEquals([cursor(bar.s), bar.last], [GLORIA.grid!.bars_ms.at(-1)!, [{ type: "taken" }, { type: "toast", text: "No more that way" }]]);
});

Deno.test("edits are sent one after the other: the next is built when the one before answered, from the grid it left, at its own cursor", () => {
  const first = run(loaded(), ...keys("Tl"), key("K"), key("b"));
  const sent = first.s.edits;
  assertEquals([first.types.filter((t) => t === "send").length, sent.inFlight?.at, sent.queued.map((e) => e.at)], [1, 0, [2_000]]);
  const answered = run(first.s, { type: "sent", sent: { ok: true, value: { grid: grid(1), cues: [], sections: [] } } });
  const body = answered.last.find((e) => e.type === "send") as { path: string; body: { op: string; at_ms: number; expect: { first_beat_ms: number } } };
  assertEquals(answered.types, ["timeline", "send", "paint"]);
  assertEquals([body.path, body.body.op, body.body.at_ms, body.body.expect.first_beat_ms], ["grid", "bar", 2_000, 1]);
  const done = run(answered.s, { type: "sent", sent: { ok: true, value: { grid: grid(1), cues: [], sections: [] } } });
  assertEquals([done.s.edits, done.types], [{ inFlight: null, queued: [], heard: false }, ["timeline", "paint"]]);
});

Deno.test("a 409 shows the grid the node sent with it; an answer with no grid shows nothing new", () => {
  const sentOne = run(loaded(), ...keys("Tl")).s;
  const conflict = run(sentOne, { type: "sent", sent: { ok: false, error: { body: { reason: "grid_changed", grid: grid(7), cues: [], sections: [] } } } });
  assertEquals([conflict.types, typeof conflict.s.load === "object" && conflict.s.load.timeline.grid?.first_beat_ms], [["timeline", "paint"], 7]);
  assertEquals(run(sentOne, { type: "sent", sent: { ok: false, error: null } }).types, []);
});

Deno.test("a grid edit heard while the editor's preview plays with the click on starts it again from the cursor; a cue does not", () => {
  const clicking = run(loaded(TIMELINE, PLAYING), key("c")).s; // c with a preview playing: restarted with the click
  const ours = run(clicking, { type: "started", ok: true, space: false }).s;
  const nudged = run(ours, ...keys("Tl"), { type: "sent", sent: { ok: true, value: { grid: grid(1), cues: [], sections: [] } } });
  assertEquals([ours.click, ours.preview.own, nudged.last.find((e) => e.type === "start")], [true, "ours", { type: "start", fromMs: 0, click: true, space: false }]);
  const cued = run(ours, ...keys("mA"), { type: "sent", sent: { ok: true, value: { grid: grid(), cues: [], sections: [] } } });
  assertEquals(cued.types.includes("start"), false);
});

Deno.test("Space starts the preview at the cursor, pauses it (the cursor goes where it paused, '' goes back) and resumes it", () => {
  const started = run(loaded(), key("K"), key(" "));
  assertEquals([started.last, started.s.preview], [[{ type: "taken" }, { type: "start", fromMs: 2_000, click: false, space: true }], { own: "asked", pending: true }]);
  assertEquals(run(started.s, key(" ")).types, ["taken"]); // one request at a time
  const ours = run(started.s, { type: "player", player: PLAYING }, { type: "started", ok: true, space: true }).s;
  const pausing = run(ours, key(" "));
  const paused = run(pausing.s, { type: "paused", player: { state: "paused", now: "sha256:a", preview: {}, position: { hash: "sha256:a", position_ms: 5_500 } } });
  const back = run(paused.s, ...keys("''"));
  assertEquals([pausing.last, cursor(paused.s), paused.s.preview.pending, cursor(back.s)], [[{ type: "taken" }, { type: "pause" }], 5_500, false, 2_000]);
  const resumed = run(run(paused.s, { type: "player", player: { previewing: true, paused: true } }).s, key(" "));
  assertEquals(resumed.last, [{ type: "taken" }, { type: "resume" }]);
});

Deno.test("while its own preview runs every cursor move seeks it", () => {
  const ours = run(loaded(), key(" "), { type: "player", player: PLAYING }, { type: "started", ok: true, space: true }).s;
  assertEquals(run(ours, key("K")).last, [{ type: "taken" }, { type: "seek", ms: 2_000 }, ...run(ours, key("K")).last.slice(2)]);
  assertEquals(run(loaded(TIMELINE, PLAYING), key("K")).types, ["taken", "paint"]); // a preview from a list: no seek
});

Deno.test("leaving stops only the editor's own preview; the node's end of it makes it no longer the editor's", () => {
  const ours = run(loaded(), key(" "), { type: "player", player: PLAYING }, { type: "started", ok: true, space: true }).s;
  assertEquals(run(ours, { type: "close", follow: false }).last, [{ type: "back" }, { type: "close", follow: false, hold: false }]);
  assertEquals(run(loaded(TIMELINE, PLAYING), { type: "close", follow: true }).last, [{ type: "close", follow: true, hold: false }]);
  const ended = run(ours, { type: "player", player: IDLE });
  assertEquals([ended.s.preview.own, ended.types, run(ended.s, { type: "close", follow: true }).types], ["none", [], ["close"]]); // its frame is asked for already
  const refused = run(loaded(), key(" "), { type: "started", ok: false, space: true }).s;
  assertEquals(refused.preview, { own: "none", pending: false });
  assertEquals(run(ours, { type: "close", follow: true }, key("j")).types, ["back", "close"]); // closed: nothing after
});

Deno.test("c is refused without a grid; with one it turns the click on and only a preview that plays restarts", () => {
  const noGrid = run(loaded({ ...TIMELINE, grid: null }), key("c"));
  assertEquals([noGrid.s.click, noGrid.last], [false, [{ type: "taken" }, { type: "toast", text: "No beat grid to click along with" }]]);
  const on = run(loaded(), key("c"));
  assertEquals([on.s.click, on.types], [true, ["taken"]]);
});

Deno.test("+ and - and a pinch zoom, and the zoom is kept; a pinch gathers until a step and goes idle", () => {
  assertEquals(run(loaded(), key("+")).last, [{ type: "taken" }, { type: "zoom", sec: 8 }, ...run(loaded(), key("+")).last.slice(2)]);
  const small = run(loaded(), { type: "pinch", deltaY: -30, deltaMode: 0, widthPx: 800 });
  const step = run(small.s, { type: "pinch", deltaY: -50, deltaMode: 0, widthPx: 800 });
  assertEquals([small.types, step.s.zoomSec, step.types.slice(0, 2)], [["pinchIdle"], 8, ["pinchIdle", "zoom"]]);
  assertEquals(run(step.s, { type: "pinchIdle" }).s.pinch, { px: 0 });
});

Deno.test("the playhead eases to the prediction a frame at a time, leads the view while it plays, and stops asking once settled", () => {
  const s = loaded(TIMELINE, PLAYING);
  const woke = run(s, { type: "progress", target: 1_000 });
  const first = run(woke.s, { type: "frame", t: 0, target: 1_000, paused: false });
  const settled = run(first.s, { type: "frame", t: 16, target: 1_000, paused: false });
  assertEquals([woke.types, first.s.smooth?.shown, typeof first.s.load === "object" && first.s.load.viewMs, first.types], [["wake"], 1_000, 1_000, ["wake", "paint"]]);
  assertEquals([settled.types, settled.s.waking], [[], false]);
  assertEquals(run(loaded(), { type: "progress", target: null }).types, []); // not this track's preview: nothing to draw
});

Deno.test("a profile picked shows; one the spectrum lacks, or the one shown, does nothing", () => {
  const blue = { id: "blue" }, rgb = { id: "rgb" };
  const spec = { meta: {}, url: "/s", profiles: { active: "rgb", bands: [], profiles: [rgb, blue] } } as never;
  const s = edUpdate(edInitial("sha256:a", "Alpha", 16, IDLE).state, { type: "loaded", data: TIMELINE, spec, profile: rgb as never }).state;
  const picked = run(s, { type: "profile", id: "blue" });
  assertEquals([picked.types, footOf(picked.s).profile], [["profile", "foot"], blue]);
  assertEquals([run(s, { type: "profile", id: "rgb" }).types, run(s, { type: "profile", id: "none" }).types], [[], []]);
});

Deno.test("a failed tile mounts the views again without the waveform, and paints them where the cursor is", () => {
  const out = run(run(loaded(), key("K")).s, { type: "tileFailed", error: "tile" });
  const paint = out.last.find((e) => e.type === "paint") as { strip: { head: number }; zoom: { cursorMs: number } };
  assertEquals([out.types, typeof out.s.load === "object" && out.s.load.spec, paint.strip.head, paint.zoom.cursorMs], [["views", "paint", "foot"], { error: "tile" }, 2_000 / 240_000, 2_000]);
});

/* ------------------------------------------------------------ rekordbox's cues become yours (#250 C4 S3) */

const HOT_B = [{ at_ms: 1_000, kind: "hot" as const, label: null, index: 1 }];
const IMPORTED: ApiTimeline = { ...TIMELINE, cues: HOT_B, cue_owner: { by: "imported" } };
const ADOPTED = { by: "user", from: "rekordbox", at_ms: Date.UTC(2026, 11, 28, 12) } as const;
const owner = (s: State) => (typeof s.load === "object" ? s.load.timeline.cue_owner : null);
const sends = (out: ReturnType<typeof run>) => out.last.filter((e) => e.type === "send");

Deno.test("opening a track with rekordbox's cues writes nothing; y sends the adopt with the cues seen, and the answer's owner shows", () => {
  const s = loaded(IMPORTED);
  const adopt = run(s, key("y"));
  assertEquals(sends(adopt), [{ type: "send", what: "make the cues yours", path: "cue", body: { op: "adopt", seen: HOT_B }, effect: { cueEdit: "adopt" }, theirs: false }]);
  const done = run(adopt.s, { type: "sent", sent: { ok: true, value: { grid: grid(), cues: HOT_B, cue_owner: ADOPTED, sections: [] } } });
  assertEquals([owner(done.s), done.last[0]], [ADOPTED, { type: "timeline", grid: grid(), cues: HOT_B, cue_owner: ADOPTED, sections: [] }]);
  assertEquals(run(s, { type: "do", effect: { cueEdit: "adopt" } }).types, ["send"]); // the button does what y does
});

Deno.test("u after an adopt is the grid route's undo, and the owner its answer says shows: rekordbox's again", () => {
  const adopted = run(loaded({ ...IMPORTED, cue_owner: ADOPTED }), key("u"));
  assertEquals((sends(adopted)[0] as { body: { op: string; seen: unknown } }).body.op, "undo");
  const undone = run(adopted.s, { type: "sent", sent: { ok: true, value: { grid: grid(), cues: HOT_B, cue_owner: { by: "imported" }, sections: [] } } });
  assertEquals(owner(undone.s), { by: "imported" });
});

Deno.test("Y on adopted cues asks first, and only the yes sends the revert; on cues not adopted it says so and sends nothing", () => {
  const s = loaded({ ...IMPORTED, cue_owner: ADOPTED });
  const asked = run(s, key("Y"));
  assertEquals(asked.last.slice(1), [{ type: "confirm", yes: { type: "do", effect: { cueEdit: "revert" } } }]);
  assertEquals(sends(run(asked.s, { type: "do", effect: { cueEdit: "revert" } }))[0], { type: "send", what: "go back to rekordbox's cues", path: "cue", body: { op: "revert", seen: HOT_B }, effect: { cueEdit: "revert" }, theirs: false });
  assertEquals(run(loaded(IMPORTED), key("Y")).last, [{ type: "taken" }, { type: "toast", text: "These cues aren't from rekordbox: nothing to go back to" }]);
});

Deno.test("a refused adopt shows nothing new; a 409 shows what the node has now, with its owner", () => {
  const out = run(loaded(IMPORTED), key("y"));
  assertEquals(run(out.s, { type: "sent", sent: { ok: false, error: { body: { reason: "nothing_to_adopt" } } } }).types, []);
  const changed = run(out.s, { type: "sent", sent: { ok: false, error: { body: { reason: "cue_changed", grid: grid(), cues: [], cue_owner: { by: "user" }, sections: [] } } } });
  assertEquals(owner(changed.s), { by: "user" });
});

Deno.test("the foot is drawn anew only for another spectrum, profile or keymap mode", () => {
  const s = loaded();
  const counted = run(s, key("4"));
  const grid = run(s, key("T"));
  const f = footOf(s);
  assertEquals([f.mode, footOf(grid.s).mode], ["normal", "grid"]);
  assertEquals([counted.types.includes("foot"), grid.types.includes("foot")], [false, true]);
  assertEquals(footUpdate(f, { type: "show", foot: footOf(counted.s) }).state === f, true);
  assertEquals(footUpdate(f, { type: "pick", id: "blue" }).effects, [{ type: "pick", id: "blue" }]);
});

/* ------------------------------------------------------------ your own phrases (#305 S1, Ludwig 1854, 1855, 1858) */

const EXPECT = { first_beat_ms: 0, bpm_hundredths: 12_000, nano_bpm: 120_000_000_000, first_beat_ns: 0, beats_per_bar: 4, beat_one: 0 };
/** An Intro from bar 1 and a Drop at 16 s (beat 32); the guides run 16 bars from each. */
const PLACED_SECTIONS = [{ beat: 0, at_ms: 0, kind: "intro" as const }, { beat: 32, at_ms: 16_000, kind: "drop" as const }];
/** After 4> from inside the Intro: the Drop moved 4 bars later, to beat 48 (24 s), and the guides run 16 bars from it. */
const PUSHED_SECTIONS = [{ beat: 0, at_ms: 0, kind: "intro" as const }, { beat: 48, at_ms: 24_000, kind: "drop" as const }];
const PUSHED = { ...grid(), by: "user" as const, phrases_ms: [0, ...Array.from({ length: 14 }, (_, i) => 24_000 + i * 16_000)] };
const PLACED: ApiTimeline = { ...TIMELINE, sections: PLACED_SECTIONS };
const sectionsOf = (s: State) => (typeof s.load === "object" ? s.load.timeline.sections : null);

Deno.test("pd places a Drop on the cursor's bar and dp removes the cursor's phrase start, with the starts seen; a count is ignored", () => {
  const placed = run(loaded(PLACED), at(5_000), ...keys("3pd"));
  assertEquals(sends(placed), [{ type: "send", what: "place the Drop start", path: "sections", body: { op: "place", at_ms: 5_000, kind: "drop", expect: EXPECT, sections: [0, 32] }, effect: { sections: "place", kind: "drop" }, theirs: false }]);
  const removed = run(loaded(PLACED), at(20_000), ...keys("dp"));
  assertEquals(sends(removed), [{ type: "send", what: "remove the phrase's start", path: "sections", body: { op: "remove", at_ms: 20_000, expect: EXPECT, sections: [0, 32] }, effect: { sections: "remove" }, theirs: false }]);
  assertEquals(run(loaded(PLACED), ...keys("px")).types.includes("send"), false); // any other key cancels
});

Deno.test("4> moves the next start after the cursor; the answer's starts and guides show, l stops on the new guide, and u sends the starts seen", () => {
  const pushed = run(loaded(PLACED), at(5_000), ...keys("4>"));
  assertEquals(sends(pushed), [{ type: "send", what: "move the next phrase's start", path: "sections", body: { op: "tail", at_ms: 5_000, bars: 4, expect: EXPECT, sections: [0, 32] }, effect: { sections: "tail", dir: 1, n: 4 }, theirs: false }]);
  const done = run(pushed.s, { type: "sent", sent: { ok: true, value: { grid: PUSHED, cues: [], cue_owner: { by: "imported" }, sections: PUSHED_SECTIONS } } });
  // Kept for the deck (timeline.ts storeTimeline) with the new guides, which the overview and the zoomed view draw.
  assertEquals([sectionsOf(done.s), done.last[0]], [PUSHED_SECTIONS, { type: "timeline", grid: PUSHED, cues: [], cue_owner: { by: "imported" }, sections: PUSHED_SECTIONS }]);
  // h and l walk the new guides: from 5 s the next is 24 s (16 s is gone), then 40 s; back from 40 s is 24 s.
  const forward = run(done.s, key("l"));
  assertEquals([cursor(forward.s), cursor(run(forward.s, key("l")).s), cursor(run(forward.s, key("l"), key("h")).s)], [24_000, 40_000, 24_000]);
  assertEquals(cursor(run(done.s, press("PageDown")).s), 24_000); // the deck's phrase key in the editor too
  // u and U are computed from the starts too: they ride along as the beats seen.
  const undo = sends(run(done.s, key("u")))[0] as { path: string; body: { op: string; sections: number[] } };
  assertEquals([undo.path, undo.body.op, undo.body.sections], ["grid", "undo", [0, 48]]);
  const redo = sends(run(done.s, key("U")))[0] as { body: { op: string; sections: number[] } };
  assertEquals([redo.body.op, redo.body.sections], ["redo", [0, 48]]);
  assertEquals((sends(run(done.s, at(30_000), key("<")))[0] as { body: unknown }).body, { op: "tail", at_ms: 30_000, bars: -1, expect: EXPECT, sections: [0, 48] });
});

Deno.test("> works in grid mode, queues behind an edit in flight, and a 409 shows the starts the node has now; a refusal shows nothing new", () => {
  const queued = run(loaded(), ...keys("Tl>"));
  assertEquals([queued.types.filter((t) => t === "send").length, queued.s.edits.queued.map((e) => e.effect)], [1, [{ sections: "tail", dir: 1, n: 1 }]]);
  const next = run(queued.s, { type: "sent", sent: { ok: true, value: { grid: grid(1), cues: [], sections: [] } } });
  assertEquals((sends(next)[0] as { path: string; body: { expect: { first_beat_ms: number } } }).body.expect.first_beat_ms, 1); // built from the grid the nudge left
  const pushed = run(loaded(), key(">")).s;
  const changed = run(pushed, { type: "sent", sent: { ok: false, error: { body: { reason: "sections_changed", grid: PUSHED, cues: [], sections: PUSHED_SECTIONS } } } });
  assertEquals([changed.types, sectionsOf(changed.s)], [["timeline", "paint"], PUSHED_SECTIONS]);
  const refused = run(pushed, { type: "sent", sent: { ok: false, error: { body: { reason: "would_cross" } } } });
  assertEquals([refused.types, sectionsOf(refused.s), refused.s.edits.inFlight], [[], [], null]);
});

Deno.test("an edit's answer without sections can't be read: it says so as for any unreadable answer, shows nothing new, and the next edit goes", () => {
  const shown = loaded({ ...TIMELINE, sections: PUSHED_SECTIONS });
  const pushed = run(shown, key(">"), key("u"));
  const unread = run(pushed.s, { type: "sent", sent: { ok: true, value: { grid: PUSHED, cues: [], cue_owner: { by: "imported" } } } });
  assertEquals(unread.last.filter((e) => e.type === "toast"), [{ type: "toast", text: "Couldn't move the next phrase's start: The node's answer could not be read." }]);
  assertEquals([unread.types.includes("timeline"), sectionsOf(unread.s), typeof unread.s.load === "object" && unread.s.load.timeline.grid?.phrases_ms[1]], [false, PUSHED_SECTIONS, 16_000]);
  assertEquals((sends(unread)[0] as { body: { op: string; sections: number[] } }).body.sections, [0, 48]); // the u queued behind it still goes, from what shows
  // A 409 without them is no more readable than a 200: the grid edits' answers too.
  const nudged = run(loaded(), ...keys("Tl"));
  const conflict = run(nudged.s, { type: "sent", sent: { ok: false, error: { body: { reason: "grid_changed", grid: grid(7), cues: [] } } } });
  assertEquals([conflict.types, conflict.last], [["toast"], [{ type: "toast", text: "Couldn't shift the grid: The node's answer could not be read." }]]);
});

Deno.test("a timeline without sections can't be read: the editor says the timeline is unavailable, as for any unreadable one", () => {
  const init = edInitial("sha256:a", "Alpha", 16, IDLE);
  const { sections: _, ...unread } = TIMELINE;
  const out = edUpdate(init.state, { type: "loaded", data: unread as ApiTimeline, spec: { meta: null }, profile: null });
  assertEquals([out.state.load, out.effects.map((e) => e.type)], ["failed", []]);
});

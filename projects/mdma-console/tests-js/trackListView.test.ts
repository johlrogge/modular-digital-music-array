/// <reference lib="deno.ns" />
// Deno.test's types; deno.json leaves deno.ns out so browser code can't use Deno
// The one track list model (trackListView.ts, #274 S3.1, ADR-072) beyond what Up next's tests
// (upNext.test.ts, queueView.test.ts, queueRows.test.ts) already guard: lists of other kinds (one that
// doesn't reorder, with a played-at end cell and a swipe that queues last) and items that are
// unavailable lines. Recently played on its page is queueView.test.ts; its own root, recentlyPlayed.test.ts.
import { assertEquals } from "./fakeNode.ts";
import { Browser } from "./fakeBrowser.ts";
import { handFrames } from "./handFrames.ts";
import { frames } from "../static/js/ui/frame.ts";
import { renderer } from "../static/js/ui/reconcile.ts";
import { firstStop, type ListAction, type ListEffect, listInitial, type ListItem, type ListKind, type ListState, listUpdate, listView, mountList, type OwnerAction, runListEffect } from "../static/js/trackListView.ts";
import type { ApiTrack } from "../types/api.d.ts";

const A = "sha256:a", B = "sha256:b";
const track = (hash: string): ApiTrack => ({
  hash,
  title: "Song " + hash.slice(-1).toUpperCase(),
  artist: "Artist",
  album: null,
  track_number: 3,
  disc: null,
  bpm: null,
  key: null,
  energy: null,
  duration_secs: null,
  added: null,
  cover_url: null,
  spectrum_url: null,
  marks: [],
});

const PLAYED: ListKind = {
  listId: "history",
  sub: "artist",
  number: "none",
  end: "played-at",
  markCurrent: false,
  quick: { label: "Queue last", icon: "plus", dir: "right", does: "queue-last" },
  order: { kind: "own", reorder: false },
  scrolls: "page",
  previews: false,
  tool: null,
};
const LINES: ListKind = { ...PLAYED, listId: "playlist", number: "line", end: "none", order: { kind: "own", reorder: true } };

const NOW = 10 * 60_000;
const source = (items: ListItem[], now = NOW) => ({
  items,
  player: { state: "idle" as const, now: null, queue: [], output: null, muted: null, preview: null },
  tracks: new Map([[A, track(A)], [B, track(B)]]),
  macros: [],
  notation: "camelot",
  sort: { by: "added", dir: "desc" } as const,
  now,
});

function after(state: ListState, ...actions: (ListAction | OwnerAction)[]): { state: ListState; effects: ListEffect[] } {
  const effects: ListEffect[] = [];
  for (const action of actions) {
    const step = listUpdate(state, action);
    state = step.state;
    effects.push(...step.effects);
  }
  return { state, effects };
}

const plays = [{ hash: A, playedAt: NOW - 5 * 60_000 }, { hash: B, playedAt: NOW - 30_000 }, { hash: A, playedAt: 0 }];

Deno.test("a played-at list draws when each item was played, told from the time it was fed, keyed as copies of a track", () => {
  const s = listInitial(source(plays), {}, PLAYED, 16);
  assertEquals(s.rows.map((r) => [r.key, r.end]), [[A + "#0", "5 min ago"], [B + "#0", "just now"], [A + "#1", "10 min ago"]]);
  // Fed later, the same plays say so; the rows whose words are the same stay the same objects.
  const later = after(s, { type: "synced", ...source(plays, NOW + 20_000) }).state;
  assertEquals([later.rows[0] === s.rows[0], later.rows[1] === s.rows[1], later.rows[0]!.end], [true, true, "5 min ago"]);
});


Deno.test("a list that doesn't reorder has no handle, no moves in its menu, no Alt-move and no drag", () => {
  const s = listInitial(source(plays), {}, PLAYED, 16);
  const menu = after(s, { type: "row-open", key: B + "#0", anchor: "more" }).effects[0] as Extract<ListEffect, { type: "menu" }>;
  assertEquals([s.ctx.reorder, menu.at, menu.track.hash, menu.extra], [null, 1, B, []]);
  assertEquals(after(s, { type: "row-key", key: A + "#0", act: { type: "move", to: 1 } }).effects, []);
  assertEquals(after(s, { type: "row-drag-began", key: A + "#0", pointerId: 1, y: 0 }).state.drag, null);
});

Deno.test("a swipe to the right on a Queue last list queues the row's track last; no button waits for it", () => {
  const s = listInitial(source(plays), {}, PLAYED, 16);
  const key = B + "#0";
  const swiped = after(
    s,
    { type: "list-touched", pointerId: 1, x: 0, y: 0 },
    { type: "row-swipe-moved", key, pointerId: 1, x: 150, y: 0 },
    { type: "list-swipe-ended", pointerId: 1 },
  );
  assertEquals([swiped.state.swipe, swiped.effects], [null, [{ type: "queue", key, quick: "last", track: track(B), busy: false }]]);
  // To the left is the wrong way: nothing is queued.
  const wrong = after(s, { type: "list-touched", pointerId: 1, x: 300, y: 0 }, { type: "row-swipe-moved", key, pointerId: 1, x: 150, y: 0 }, { type: "list-swipe-ended", pointerId: 1 });
  assertEquals(wrong.effects, []);
});

const lines: ListItem[] = [{ token: "t1", reason: "Not in the library" }, A, { token: "t2", reason: "Gone" }, B];

Deno.test("unavailable lines are drawn in their place, numbered as lines, keyed apart from any track", () => {
  const s = listInitial(source(lines), {}, LINES, 16);
  assertEquals(s.rows.map((r) => [r.kind, r.key, r.at, r.number]), [
    ["unavailable", "~t1#0", 0, "1"],
    ["track", A + "#0", 1, "2"],
    ["unavailable", "~t2#0", 2, "3"],
    ["track", B + "#0", 3, "4"],
  ]);
  // The first row that takes the focus is the Tab stop: a line with no end cell takes none.
  assertEquals(s.rows.map((r) => r.tabStop), [false, true, false, false]);
});

Deno.test("a key's step goes past the unavailable lines, and End and Home go to the last and first track", () => {
  const s = listInitial(source(lines), {}, LINES, 16);
  const down = after(s, { type: "row-step", key: A + "#0", by: 1 }).state;
  const home = after(down, { type: "row-step", key: B + "#0", by: "first" }).state;
  const end = after(home, { type: "row-step", key: A + "#0", by: "last" }).state;
  assertEquals([down.tabStop, home.tabStop, end.tabStop], [B + "#0", A + "#0", B + "#0"]);
  // A line's key steps nowhere, and acts on nothing.
  assertEquals(after(s, { type: "row-step", key: "~t1#0", by: 1 }).state === s, true);
  assertEquals(after(s, { type: "row-open", key: "~t2#0", anchor: "more" }).effects, []);
});

/* ------------------------------------------------------------ the bare page's keys (#274 S4.4) */

Deno.test("a key on the bare page enters the list at its Tab stop, its first row or its last, past the lines, and asks for the focus", () => {
  const s = after(listInitial(source(lines), {}, LINES, 16), { type: "row-focus", key: B + "#0" }).state;
  const entered = (by: "stop" | "first" | "last", from = s) => {
    const next = after(from, { type: "list-enter", by }).state;
    return [next.tabStop, next.stepped, next.asked - from.asked];
  };
  assertEquals([entered("stop"), entered("first"), entered("last")], [[B + "#0", B + "#0", 1], [A + "#0", A + "#0", 1], [B + "#0", B + "#0", 1]]);
  // With no Tab stop chosen yet, the first row that takes the focus is it.
  const fresh = listInitial(source(lines), {}, LINES, 16);
  assertEquals(entered("stop", fresh), [A + "#0", A + "#0", 1]);
  // The row it enters at carries the ask, so the draw focuses it.
  assertEquals(after(s, { type: "list-enter", by: "first" }).state.rows.find((r) => r.key === A + "#0")!.focusAsk, s.asked + 1);
});

Deno.test("a Tab stop the narrowing hides is not entered at: the first row it shows is; a list with no row that takes the focus is not entered", () => {
  const s = after(listInitial(source(lines), {}, LINES, 16), { type: "row-focus", key: A + "#0" }, { type: "narrowed", narrow: { kind: "matched", set: new Set([B]), filters: 0 } }).state;
  assertEquals(after(s, { type: "list-enter", by: "stop" }).state.tabStop, B + "#0");
  const none = listInitial(source([{ token: "t1", reason: "Gone" }]), {}, LINES, 16);
  assertEquals(after(none, { type: "list-enter", by: "first" }).state === none, true);
});

Deno.test("a mounted list is in the world's registry, whose enter gives it the bare page's key, until it stops", () => {
  const doc = new Browser();
  const box = doc.el("div");
  doc.body.append(box);
  const added: [unknown, (by: "stop" | "first" | "last") => void][] = [];
  let dropped = 0;
  const world = {
    doc,
    frames: { next: (f: () => void) => doc.frame(f), draw: (draw: () => void) => draw() },
    report: (e: unknown) => {
      throw e;
    },
    node: { queue: () => Promise.resolve(), mark: () => {}, preview: () => {}, editor: () => {}, menu: () => {} },
    storage: { get: () => null, set: () => {} },
    remPx: () => 16,
    sort: () => {},
    lists: { add: (b: HTMLElement, enter: (by: "stop" | "first" | "last") => void) => (added.push([b, enter]), () => void dropped++) },
  };
  const app = { init: { state: listInitial(source(plays), {}, PLAYED, 16), effects: [] }, update: listUpdate, view: (s: ListState) => [listView<ListAction>(s)] };
  const { stop } = mountList<ListState, ListAction, ListEffect>(box as unknown as HTMLElement, app, world, (effect) => effect);
  doc.viewport.resize(600);
  box.querySelector("ul.trows")!.rect = { x: 0, y: 0, width: 1000, height: 180 };
  doc.tick();
  const [b, enter] = added[0]!;
  enter("last");
  const last = box.querySelectorAll(".trow")[2]!;
  const entered = [added.length, b === box, doc.activeElement === last];
  stop();
  stop();
  assertEquals([entered, dropped], [[1, true, true], 1]);
});

Deno.test("a narrowing never matches an unavailable line", () => {
  const s = after(listInitial(source(lines), {}, LINES, 16), { type: "narrowed", narrow: { kind: "matched", set: new Set([A, B]), filters: 0 } }).state;
  assertEquals([s.rows.map((r) => r.key), s.matched], [[A + "#0", B + "#0"], 2]);
});

/* ------------------------------------------------------------ preview lists and the tool (#274 S4.2) */

/** The workbench's library pane as a list: preview rows, an Add tool, lines among the tracks to show the steps go past them. */
const PREVIEWS: ListKind = { ...LINES, listId: "wb-lib", number: "none", order: { kind: "own", reorder: false }, previews: true, tool: { icon: "plus", label: "Add", key: null, lines: false } };
const C = "sha256:c";
const withC = (items: ListItem[]) => ({ ...source(items), tracks: new Map([[A, track(A)], [B, track(B)], [C, track(C)]]) });
const previewItems: ListItem[] = [A, { token: "t1", reason: "Gone" }, { token: "t2", reason: "Gone" }, B, C];

Deno.test("a preview list previews on a click and on P, where another list opens its menu", () => {
  const s = listInitial(withC(previewItems), {}, PREVIEWS, 16);
  const clicked = after(s, { type: "row-preview", key: B + "#0" }, { type: "row-key", key: C + "#0", act: { type: "preview" } }).effects;
  assertEquals([s.ctx.previews, clicked], [true, [{ type: "preview", track: track(B) }, { type: "preview", track: track(C) }]]);
});

Deno.test("Shift+Down on a preview row previews the next track row past the unavailable lines, and takes the Tab stop and the focus there", () => {
  const s = listInitial(withC(previewItems), {}, PREVIEWS, 16);
  const down = after(s, { type: "row-key", key: A + "#0", act: { type: "preview-step", step: 1 } });
  const up = after(down.state, { type: "row-key", key: B + "#0", act: { type: "preview-step", step: -1 } });
  assertEquals([down.effects, down.state.tabStop, down.state.stepped, down.state.asked], [[{ type: "preview", track: track(B) }], B + "#0", B + "#0", 1]);
  assertEquals([up.effects, up.state.tabStop, up.state.asked], [[{ type: "preview", track: track(A) }], A + "#0", 2]);
  // The stepped row carries the ask, so the draw focuses it.
  assertEquals(down.state.rows.find((r) => r.key === B + "#0")!.focusAsk, 1);
});

Deno.test("a preview step past the last track row, or in a list that doesn't preview, does nothing", () => {
  const s = listInitial(withC(previewItems), {}, PREVIEWS, 16);
  const last = after(s, { type: "row-key", key: C + "#0", act: { type: "preview-step", step: 1 } });
  const plain = listInitial(withC(previewItems), {}, { ...PREVIEWS, previews: false }, 16);
  assertEquals([last.state === s, last.effects, after(plain, { type: "row-key", key: A + "#0", act: { type: "preview-step", step: 1 } }).effects], [true, [], []]);
});

Deno.test("a narrowed preview list steps among the rows it shows, drawn or not", () => {
  const many: ListItem[] = [A, ...Array.from({ length: 500 }, () => B), C];
  const s = after(listInitial(withC(many), {}, PREVIEWS, 16), { type: "seen", top: 0, height: 600 }, { type: "narrowed", narrow: { kind: "matched", set: new Set([A, C]), filters: 0 } }).state;
  const down = after(s, { type: "row-key", key: A + "#0", act: { type: "preview-step", step: 1 } });
  assertEquals([down.effects, down.state.tabStop, down.state.rows.map((r) => r.key)], [[{ type: "preview", track: track(C) }], C + "#0", [A + "#0", C + "#0"]]);
});

Deno.test("the tool of a row is its owner's effect, with the row's index; a list with no tool gives none", () => {
  const s = listInitial(withC(previewItems), {}, PREVIEWS, 16);
  const plain = listInitial(withC(previewItems), {}, { ...PREVIEWS, tool: null }, 16);
  assertEquals([s.ctx.tool, after(s, { type: "row-tool", key: B + "#0" }).effects], [{ icon: "plus", label: "Add", key: null, lines: false }, [{ type: "tool", key: B + "#0", at: 3 }]]);
  assertEquals(after(plain, { type: "row-tool", key: B + "#0" }).effects, []);
});

Deno.test("a primary menu entry reaches the menu as its primary item; the others as before", () => {
  const doc = new Browser();
  const menus: unknown[][] = [];
  const acts: unknown[] = [];
  const world = {
    doc,
    frames: handFrames(doc, () => {}),
    report: (e: unknown) => {
      throw e;
    },
    node: { queue: () => Promise.resolve(), mark: () => {}, preview: () => {}, editor: () => {}, menu: (_a: unknown, _t: unknown, extra: readonly unknown[]) => void menus.push([...extra]) },
    storage: { get: () => null, set: () => {} },
    remPx: () => 16,
    sort: () => {},
    lists: { add: () => () => {} },
  };
  const box = doc.el("div");
  box.append(doc.el("li", { "data-at": "0" }, doc.el("div", { class: "trow", "data-mid": A }, doc.el("button", { "aria-haspopup": "menu" }))));
  const add = { type: "menu-closed", key: A + "#0" } as const;
  const extra = [{ icon: "plus", label: "Add to playlist", act: add, primary: true as const }, { icon: "up", label: "Move up", act: add }];
  const at = { box: box as unknown as HTMLElement, drawn: { keys: [A + "#0"], ats: [0] }, world, listId: "wb-lib", act: (a: unknown) => void acts.push(a) };
  runListEffect({ type: "menu", key: A + "#0", at: 0, compact: false, track: track(A), extra }, at);
  const items = menus[0] as unknown[][];
  assertEquals(items.map((m) => [m[0], m[1], m[3]]), [["plus", "Add to playlist", "primary"], ["up", "Move up", undefined]]);
  (items[0]![2] as () => void)();
  assertEquals(acts, [add]);
});

Deno.test("an owner's effect that reaches the list's runner is a fault, said, never dropped", () => {
  const doc = new Browser();
  const reports: string[] = [];
  const world = {
    doc,
    frames: handFrames(doc, () => {}),
    report: (e: unknown) => reports.push((e as Error).message),
    node: { queue: () => Promise.resolve(), mark: () => {}, preview: () => {}, editor: () => {}, menu: () => {} },
    storage: { get: () => null, set: () => {} },
    remPx: () => 16,
    sort: () => {},
    lists: { add: () => () => {} },
  };
  const at = { box: doc.el("div") as unknown as HTMLElement, drawn: null, world, listId: "history", act: () => {} };
  runListEffect({ type: "moved", expect: [A, B], from: 0, to: 1 }, at);
  runListEffect({ type: "quick", key: A + "#0", at: 0 }, at);
  runListEffect({ type: "tool", key: A + "#0", at: 0 }, at);
  assertEquals(reports, [
    "track list history: its owner took no 'moved' effect",
    "track list history: its owner took no 'quick' effect",
    "track list history: its owner took no 'tool' effect",
  ]);
});

/* ------------------------------------------------------------ the playlist pane's model (#274 S4.3) */

/** The workbench's playlist pane as a list: its own order that reorders, line numbers, preview rows, and Remove on Delete on every line. */
const EDITS: ListKind = { ...LINES, listId: "wb-pl", previews: true, tool: { icon: "trash", label: "Remove", key: "Delete", lines: true } };
const DELETE = { type: "delete" } as const;

Deno.test("a tool on lines makes every unavailable line take the focus, and a key's step stops on them", () => {
  const s = listInitial(source(lines), {}, EDITS, 16);
  const down = after(s, { type: "row-step", key: "~t1#0", by: 1 }).state;
  const next = after(down, { type: "row-step", key: A + "#0", by: 1 }).state;
  assertEquals([s.rows.map((r) => r.tabStop), down.tabStop, next.tabStop], [[true, false, false, false], A + "#0", "~t2#0"]);
});

Deno.test("the tool's click and its Delete are the owner's tool effect on any line; Delete with no tool on it is nothing", () => {
  const s = listInitial(source(lines), {}, EDITS, 16);
  const effects = after(s, { type: "row-tool", key: "~t2#0" }, { type: "row-key", key: "~t1#0", act: DELETE }, { type: "row-key", key: B + "#0", act: DELETE }).effects;
  assertEquals(effects, [{ type: "tool", key: "~t2#0", at: 2 }, { type: "tool", key: "~t1#0", at: 0 }, { type: "tool", key: B + "#0", at: 3 }]);
  const adds = listInitial(source(lines), {}, { ...EDITS, tool: { icon: "plus", label: "Add", key: null, lines: false } }, 16);
  assertEquals([after(adds, { type: "row-key", key: B + "#0", act: DELETE }).effects, after(listInitial(source(lines), {}, LINES, 16), { type: "row-key", key: B + "#0", act: DELETE }).effects], [[], []]);
});

Deno.test("Esc on a row, a track's or a line's, lets go of it: the blur effect, and nothing else changes", () => {
  const s = listInitial(source(lines), {}, EDITS, 16);
  const track = after(s, { type: "row-key", key: A + "#0", act: { type: "let-go" } });
  const line = after(s, { type: "row-key", key: "~t1#0", act: { type: "let-go" } });
  assertEquals([track.effects, track.state === s, line.effects], [[{ type: "blur", key: A + "#0" }], true, [{ type: "blur", key: "~t1#0" }]]);
});

Deno.test("focus-at puts the Tab stop on the first row shown that takes the focus at the index or after it, else on the last; with ask, the focus too", () => {
  // No tool on lines: the line at 1 takes no focus.
  const s = listInitial(source([A, { token: "t1", reason: "Gone" }, B, A]), {}, LINES, 16);
  const at1 = after(s, { type: "focus-at", at: 1, ask: true }).state;
  const past = after(s, { type: "focus-at", at: 9, ask: true }).state;
  const quiet = after(at1, { type: "focus-at", at: 0, ask: false }).state;
  assertEquals([at1.tabStop, at1.stepped, at1.asked, at1.rows.find((r) => r.key === B + "#0")!.focusAsk], [B + "#0", B + "#0", 1, 1]);
  assertEquals([past.tabStop, past.asked], [A + "#1", 1]);
  assertEquals([quiet.tabStop, quiet.stepped, quiet.asked, quiet.rows.some((r) => r.focusAsk !== null)], [A + "#0", null, 1, false]);
  // While narrowed, among the rows shown: none at 1 or after but A's second copy.
  const narrowed = after(s, { type: "narrowed", narrow: { kind: "matched", set: new Set([A]), filters: 0 } }, { type: "focus-at", at: 1, ask: true }).state;
  assertEquals(narrowed.tabStop, A + "#1");
});

Deno.test("firstStop: the index of the first row shown that takes the focus, drawn or not", () => {
  const plain = listInitial(source(lines), {}, LINES, 16);
  const tooled = listInitial(source(lines), {}, EDITS, 16);
  const narrowed = after(plain, { type: "narrowed", narrow: { kind: "matched", set: new Set([B]), filters: 0 } }).state;
  const empty = listInitial(source([]), {}, EDITS, 16);
  assertEquals([firstStop(plain), firstStop(tooled), firstStop(narrowed), firstStop(empty)], [1, 0, 3, null]);
});

Deno.test("the owner's insertion is kept in the state, and the same one keeps the state", () => {
  const s = listInitial(source(lines), {}, EDITS, 16);
  const at2 = after(s, { type: "insertion", at: 2 }).state;
  assertEquals([s.insertion, at2.insertion, after(at2, { type: "insertion", at: 2 }).state === at2, at2.rows === s.rows], [null, 2, true, true]);
});

/** The classes of the li's `s` draws, by index: the insertion marker's among them. */
function marks(s: ListState): Record<string, string> {
  const doc = new Browser();
  const box = doc.el("div");
  renderer<ListAction>(box, doc, () => {})([listView<ListAction>(s)]);
  return Object.fromEntries(box.querySelectorAll("li[data-at]").filter((li) => li.hasAttribute("class")).map((li) => [li.dataset.at!, li.getAttribute("class")!]));
}

Deno.test("the insertion marker is drawn above the first row shown at the gap or after it, else below the last row shown; none without an insertion", () => {
  const s = listInitial(source(lines), {}, EDITS, 16);
  const at = (insertion: number | "end", state = s) => marks(after(state, { type: "insertion", at: insertion }).state);
  assertEquals([marks(s), at(0), at(2), at(4), at("end")], [{}, { 0: "ins-before" }, { 2: "ins-before" }, { 3: "ins-after" }, { 3: "ins-after" }]);
  // Narrowed to A's line: a gap before a hidden line marks the next row shown, and past the last row shown, below it.
  const narrowed = after(s, { type: "narrowed", narrow: { kind: "matched", set: new Set([A]), filters: 0 } }).state;
  assertEquals([at(0, narrowed), at(2, narrowed)], [{ 1: "ins-before" }, { 1: "ins-after" }]);
});

Deno.test("the blur effect takes the focus from what has it in the row, and leaves the focus elsewhere alone", () => {
  const doc = new Browser();
  const box = doc.el("div");
  const button = doc.el("button");
  box.append(doc.el("li", { "data-at": "1" }, doc.el("div", { class: "trow", tabindex: "0" }, button)), doc.el("li", { "data-at": "2" }));
  const other = doc.el("input");
  doc.body.append(box, other);
  const world = {
    doc,
    frames: handFrames(doc, () => {}),
    report: (e: unknown) => {
      throw e;
    },
    node: { queue: () => Promise.resolve(), mark: () => {}, preview: () => {}, editor: () => {}, menu: () => {} },
    storage: { get: () => null, set: () => {} },
    remPx: () => 16,
    sort: () => {},
    lists: { add: () => () => {} },
  };
  const at = { box: box as unknown as HTMLElement, drawn: { keys: ["~t0#0", A + "#0"], ats: [1, 2] }, world, listId: "wb-pl", act: () => {} };
  button.focus();
  runListEffect({ type: "blur", key: "~t0#0" }, at);
  const left = doc.activeElement;
  other.focus();
  runListEffect({ type: "blur", key: "~t0#0" }, at);
  assertEquals([left, doc.activeElement === other], [null, true]);
});

/** A list of `n` rows in the page, on a document whose frames run when the test says, with the page's one frame queue. */
function inPage(n: number) {
  const doc = new Browser();
  const box = doc.el("div");
  doc.body.append(box);
  const world = {
    doc,
    frames: frames((f) => doc.frame(f)),
    report: (e: unknown) => {
      throw e;
    },
    node: { queue: () => Promise.resolve(), mark: () => {}, preview: () => {}, editor: () => {}, menu: () => {} },
    storage: { get: () => null, set: () => {} },
    remPx: () => 16,
    sort: () => {},
    lists: { add: () => () => {} },
  };
  const many: ListItem[] = Array.from({ length: n }, (_, i) => (i % 2 ? A : B));
  const app = { init: { state: listInitial(source(many), {}, PLAYED, 16), effects: [] }, update: listUpdate, view: (s: ListState) => [listView<ListAction>(s)] };
  doc.viewport.resize(600);
  mountList<ListState, ListAction, ListEffect>(box as unknown as HTMLElement, app, world, (effect) => effect);
  doc.tick(); // the first draw
  const ul = box.querySelector("ul.trows")!;
  ul.rect = { x: 0, y: 254, width: 1000, height: n * 60 };
  doc.tick(); // what the window shows of the list, told and drawn in that frame
  const ats = () => box.querySelectorAll("li[data-at]").map((li) => Number(li.dataset.at));
  return { doc, ul, ats };
}

Deno.test("a list in the page that moves by less than draws other rows draws nothing, and asks for no frame to measure it again", () => {
  // The view's entrance (app.css `.view`'s fade: translateY(4px) over .24 s) moves the list under the
  // window by a fraction of a pixel each frame. Each draw that changes something is followed by a frame
  // that measures the list (utsikt's watch.viewport): were a told place that draws the same rows drawn
  // again, every frame of the fade would draw, measure and draw again (#274: a first draw ~250 ms long,
  // whatever the length). utsikt (v0.26.0) measures nothing after a draw of the same state.
  const { doc, ul, ats } = inPage(1000);
  const told = ats();
  const queued: number[] = [];
  for (let i = 0; i < 5; i++) {
    ul.rect = { ...ul.rect, y: ul.rect.y - 0.2 };
    doc.tick();
    queued.push(doc.frames.length);
  }
  assertEquals([told.at(-1), queued, ats()], [13, [0, 0, 0, 0, 0], told]);
});

Deno.test("a scroll that shows other rows draws them in the frame that measured it", () => {
  // One frame queue for the page (utsikt's ui/frame.ts): the action a measure gives is drawn at that
  // frame's end, before the browser paints, never a frame later with the old rows shown.
  const { doc, ats } = inPage(1000);
  // 2,746 px down, less the overscan's four rows of 60 px.
  doc.viewport.scroll(3000);
  doc.tick();
  assertEquals(ats()[0], 41);
});

Deno.test("a draw that throws partway is tried again by the next action, even one that keeps the state", () => {
  // utsikt's "the next action tries again" (ui/app.ts): a state counts as drawn only once its draw ended.
  const doc = new Browser();
  const box = doc.el("div");
  doc.body.append(box);
  const reports: string[] = [];
  const world = {
    doc,
    frames: { next: (f: () => void) => doc.frame(f), draw: (draw: () => void) => draw() },
    report: (e: unknown) => void reports.push((e as Error).message),
    node: { queue: () => Promise.resolve(), mark: () => {}, preview: () => {}, editor: () => {}, menu: () => {} },
    storage: { get: () => null, set: () => {} },
    remPx: () => 16,
    sort: () => {},
    lists: { add: () => () => {} },
  };
  const create = doc.createElementNS.bind(doc);
  let fail = true;
  doc.createElementNS = (namespace: string | null, tag: string) => {
    if (fail && tag === "li") {
      fail = false;
      throw new Error("the page refused a row");
    }
    return create(namespace, tag);
  };
  const app = { init: { state: listInitial(source(plays), {}, PLAYED, 16), effects: [] }, update: listUpdate, view: (s: ListState) => [listView<ListAction>(s)] };
  const { dispatch } = mountList<ListState, ListAction, ListEffect>(box as unknown as HTMLElement, app, world, (effect) => effect);
  const before = box.querySelectorAll("li[data-at]").length;
  dispatch({ type: "menu-closed", key: A + "#0" }); // no menu is open: the state stays the same
  assertEquals([reports, before, box.querySelectorAll("li[data-at]").length], [["the page refused a row"], 0, 3]);
});

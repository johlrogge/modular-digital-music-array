/// <reference lib="deno.ns" />
// Deno.test's types; deno.json leaves deno.ns out so browser code can't use Deno
// The workbench's panes as data (workbenchRows.ts, #274 S4.2 and S4.3): what their updates make of the list
// model's effects. The library pane: its tool button, a swipe to the right and its menu's Add add the row's
// track; the page (workbench.js) adds it at the insertion cursor, which workbench.test.ts covers on the page.
// The playlist pane: its tool, Delete and its menu remove a line, its moves move one, and the focus, a step
// past the first row and Esc move the page's insertion cursor by ADR-062 §2's rules.
import { Browser, install } from "./fakeBrowser.ts";
import { assertEquals } from "./fakeNode.ts";
import type { ApiTrack } from "../types/api.d.ts";

install(new Browser());
const { initial } = await import("../static/js/rowPane.ts");
const { LIB_KIND, libUpdate, PL_KIND, plUpdate } = await import("../static/js/workbenchRows.ts");
const { cursorAfter, cursorBefore, endCursor } = await import("../static/js/cursorLogic.js");
type State = import("../static/js/rowPane.ts").State;
type LibAction = import("../static/js/workbenchRows.ts").LibAction;
type LibEffect = import("../static/js/workbenchRows.ts").LibEffect;
type PlState = import("../static/js/workbenchRows.ts").PlState;
type PlAction = import("../static/js/workbenchRows.ts").PlAction;
type PlEffect = import("../static/js/workbenchRows.ts").PlEffect;
type ListItem = import("../static/js/trackListView.ts").ListItem;

const A = "sha256:a", B = "sha256:b";
const track = (hash: string): ApiTrack => ({
  hash,
  title: "Song " + hash.slice(-1).toUpperCase(),
  artist: "Artist",
  album: null,
  track_number: null,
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
const NOTE = ["", ""] as const;
const source = {
  items: [A, B],
  player: { state: "idle" as const, now: null, queue: [], output: null, muted: null, preview: null },
  tracks: new Map([[A, track(A)], [B, track(B)]]),
  macros: [],
  notation: "camelot",
  sort: { by: "title", dir: "asc" } as const,
  now: 0,
  missing: NOTE,
  filters: null,
};
const pane = (): State => initial(source, NOTE, {}, LIB_KIND, 16).state;

function after(state: State, ...actions: LibAction[]): LibEffect[] {
  const effects: LibEffect[] = [];
  for (const action of actions) {
    const step = libUpdate(state, action);
    state = step.state;
    effects.push(...step.effects);
  }
  return effects;
}

Deno.test("the library pane is sorted, with preview rows, an Add tool and a swipe to the right that is its own", () => {
  const k = LIB_KIND;
  assertEquals([k.listId, k.order, k.previews, k.tool, k.quick], ["wb-lib", { kind: "sorted" }, true, { icon: "plus", label: "Add", key: null, lines: false }, { label: "Add", icon: "plus", dir: "right", does: "owner" }]);
});

Deno.test("the Add tool of a row adds its track", () => {
  assertEquals(after(pane(), { type: "row-tool", key: B + "#0" }), [{ type: "add", track: track(B) }]);
});

Deno.test("a swipe to the right past the threshold adds the row's track; a short one adds nothing", () => {
  const key = A + "#0";
  const swipe = (x: number): LibAction[] => [
    { type: "list-touched", pointerId: 1, x: 0, y: 0 },
    { type: "row-swipe-moved", key, pointerId: 1, x, y: 0 },
    { type: "list-swipe-ended", pointerId: 1 },
  ];
  assertEquals([after(pane(), ...swipe(150)), after(pane(), ...swipe(40))], [[{ type: "add", track: track(A) }], []]);
});

Deno.test("a row's menu has Add to playlist first among its own items, as its primary item, and choosing it adds the row's track", () => {
  const [menu] = after(pane(), { type: "row-open", key: B + "#0", anchor: "more" }) as Extract<LibEffect, { type: "menu" }>[];
  assertEquals([menu!.type, menu!.at, menu!.extra], ["menu", 1, [{ icon: "plus", label: "Add to playlist", act: { type: "add-track", track: track(B) }, primary: true }]]);
  assertEquals(after(pane(), menu!.extra[0]!.act), [{ type: "add", track: track(B) }]);
});

Deno.test("the menu's Add adds the track it was opened on, though the rows moved under the open menu", () => {
  const opened = libUpdate(pane(), { type: "row-open", key: B + "#0", anchor: "more" });
  const add = (opened.effects[0] as Extract<LibEffect, { type: "menu" }>).extra[0]!.act;
  // A reload sorts the catalogue anew while the menu is open: B is first now, A where B was.
  const moved = libUpdate(opened.state, { type: "sourced", ...source, items: [B, A] }).state;
  assertEquals([moved.items, after(moved, add)], [[B, A], [{ type: "add", track: track(B) }]]);
});

Deno.test("the list's other effects are the list's", () => {
  assertEquals(after(pane(), { type: "row-preview", key: A + "#0" }), [{ type: "preview", track: track(A) }]);
});

/* ------------------------------------------------------------ the playlist pane (#274 S4.3) */

const C = "sha256:c";
/** The playlist: an unavailable line first, then A, B, C. */
const LINE = Object.freeze({ token: "t1", reason: "Gone" });
const PLAYLIST: ListItem[] = [LINE, A, B, C];
const plSource = (items: readonly ListItem[] = PLAYLIST) => ({ ...source, items, tracks: new Map([[A, track(A)], [B, track(B)], [C, track(C)]]) });
/** The playlist pane fed `items`, its cursor at `cursor`. */
function playlistPane(cursor = endCursor(), items: readonly ListItem[] = PLAYLIST): PlState {
  const s = { ...initial(plSource(items), NOTE, {}, PL_KIND, 16).state, cursor: endCursor(), kept: null };
  return plUpdate(s, { type: "cursor", cursor }).state;
}
/** What `actions` make of the playlist pane `state`: the state, and the effects. */
function plAfter(state: PlState, ...actions: PlAction[]): { state: PlState; effects: PlEffect[] } {
  const effects: PlEffect[] = [];
  for (const action of actions) {
    const step = plUpdate(state, action);
    state = step.state;
    effects.push(...step.effects);
  }
  return { state, effects };
}
const said = (cursor: unknown, announce: boolean) => ({ type: "cursor", cursor, announce });

Deno.test("the playlist pane is in its own order, which reorders, numbered by line, with preview rows, Remove on Delete on every line, and a swipe that queues last", () => {
  const k = PL_KIND;
  assertEquals([k.listId, k.order, k.number, k.previews, k.tool, k.quick], ["wb-pl", { kind: "own", reorder: true }, "line", true, { icon: "trash", label: "Remove", key: "Delete", lines: true }, { label: "Queue last", icon: "plus", dir: "right", does: "queue-last" }]);
});

Deno.test("Remove: the tool and Delete on a line remove it, an unavailable line too", () => {
  const del = { type: "delete" } as const;
  const { effects } = plAfter(playlistPane(), { type: "row-tool", key: B + "#0" }, { type: "row-key", key: C + "#0", act: del }, { type: "row-key", key: "~t1#0", act: del }, { type: "row-tool", key: "~t1#0" });
  assertEquals(effects, [{ type: "remove", at: 2 }, { type: "remove", at: 3 }, { type: "remove", at: 0 }, { type: "remove", at: 0 }]);
});

Deno.test("a row's menu has Remove from playlist before the moves, and it removes the line it was opened on; one opened on other lines removes nothing", () => {
  const s = playlistPane();
  const [menu] = plAfter(s, { type: "row-open", key: B + "#0", anchor: "more" }).effects as Extract<PlEffect, { type: "menu" }>[];
  assertEquals(menu!.extra.map((m) => m.label), ["Remove from playlist (Del)", "Move up (Alt+↑)", "Move down (Alt+↓)"]);
  const remove = menu!.extra[0]!.act;
  const moved = plUpdate(s, { type: "sourced", ...plSource([A, B, C]), missing: NOTE, filters: null }).state;
  assertEquals([plAfter(s, remove).effects, plAfter(moved, remove).effects], [[{ type: "remove", at: 2 }], []]);
});

Deno.test("Alt+Down, the menu's Move up and a drop move a line; a move made on other lines moves nothing", () => {
  const s = playlistPane();
  const [menu] = plAfter(s, { type: "row-open", key: B + "#0", anchor: "more" }).effects as Extract<PlEffect, { type: "menu" }>[];
  const up = menu!.extra[1]!.act;
  const drop: PlAction[] = [
    { type: "row-drag-began", key: A + "#0", pointerId: 1, y: 0 },
    { type: "row-drag-ended", key: A + "#0", pointerId: 1, y: 10_000 }, // past the end: to the last place
  ];
  assertEquals(plAfter(s, { type: "row-key", key: A + "#0", act: { type: "move", to: 2 } }, up, ...drop).effects, [
    { type: "move", from: 1, to: 2 },
    { type: "move", from: 2, to: 1 },
    { type: "move", from: 1, to: 3 },
  ]);
  const later = plUpdate(s, { type: "sourced", ...plSource([A, B, C]), missing: NOTE, filters: null }).state;
  assertEquals(plAfter(later, up).effects, []);
});

Deno.test("while narrowed nothing reorders: no moves in the menu, no Alt-move, no drag", () => {
  const s = plAfter(playlistPane(), { type: "narrowed", narrow: { kind: "matched", set: new Set([A, B]), filters: 0 } }).state;
  const [menu] = plAfter(s, { type: "row-open", key: B + "#0", anchor: "more" }).effects as Extract<PlEffect, { type: "menu" }>[];
  assertEquals([menu!.extra.map((m) => m.label), plAfter(s, { type: "row-key", key: A + "#0", act: { type: "move", to: 2 } }).effects, s.ctx.reorder], [
    ["Remove from playlist (Del)"],
    [],
    { enabled: false, hint: "Reordering is off while filtered" },
  ]);
});

Deno.test("a swipe to the right queues the line's track last", () => {
  const key = B + "#0";
  const { effects } = plAfter(playlistPane(), { type: "list-touched", pointerId: 1, x: 0, y: 0 }, { type: "row-swipe-moved", key, pointerId: 1, x: 150, y: 0 }, { type: "list-swipe-ended", pointerId: 1 });
  assertEquals(effects, [{ type: "queue", key, quick: "last", track: track(B), busy: false }]);
});

/* The insertion cursor (ADR-062 §2), as the pane turns rows' focus and keys into it. */

Deno.test("the cursor follows the focus: a line that takes it is selected, the cursor after it, said quietly; its marker drawn there", () => {
  const { state, effects } = plAfter(playlistPane(), { type: "row-focus", key: B + "#0" });
  assertEquals([effects, state.cursor, state.insertion, state.tabStop], [[said(cursorAfter(2), false)], cursorAfter(2), 3, B + "#0"]);
  // An unavailable line too: it takes the focus.
  assertEquals(plAfter(playlistPane(), { type: "row-focus", key: "~t1#0" }).effects, [said(cursorAfter(0), false)]);
});

Deno.test("the focus coming back to the line the cursor is before keeps the cursor before it", () => {
  assertEquals(plAfter(playlistPane(cursorBefore(0)), { type: "row-focus", key: "~t1#0" }).effects, [said(cursorBefore(0), false)]);
});

Deno.test("Up from the first line that takes the focus puts the cursor before it, said aloud, and the focus stays; Down from there selects it again", () => {
  const s = plAfter(playlistPane(), { type: "row-focus", key: "~t1#0" }).state;
  const up = plAfter(s, { type: "row-step", key: "~t1#0", by: -1 });
  const down = plAfter(up.state, { type: "row-step", key: "~t1#0", by: 1 });
  assertEquals([up.effects, up.state.insertion, up.state.tabStop, up.state.asked], [[said(cursorBefore(0), true)], 0, "~t1#0", s.asked]);
  assertEquals([down.effects, down.state.cursor, down.state.tabStop, down.state.asked], [[said(cursorAfter(0), false)], cursorAfter(0), "~t1#0", s.asked]);
  // Up again from before it is the list's step, which has nowhere to go: the cursor stays.
  const again = plAfter(up.state, { type: "row-step", key: "~t1#0", by: -1 });
  assertEquals([again.effects, again.state.cursor], [[], cursorBefore(0)]);
});

Deno.test("Up and Down on any other line move the focus, and the focus the cursor", () => {
  const s = plAfter(playlistPane(), { type: "row-focus", key: B + "#0" }).state;
  const up = plAfter(s, { type: "row-step", key: B + "#0", by: -1 });
  assertEquals([up.effects, up.state.tabStop, up.state.stepped, up.state.cursor], [[], A + "#0", A + "#0", cursorAfter(2)]);
  assertEquals(plAfter(up.state, { type: "row-focus", key: A + "#0" }).effects, [said(cursorAfter(1), false)]);
});

Deno.test("while narrowed, Up from the first line shown puts the cursor before it in the full playlist", () => {
  const s = plAfter(playlistPane(), { type: "narrowed", narrow: { kind: "matched", set: new Set([B, C]), filters: 0 } }, { type: "row-focus", key: B + "#0" }).state;
  assertEquals(plAfter(s, { type: "row-step", key: B + "#0", by: -1 }).effects, [said(cursorBefore(2), true)]);
});

Deno.test("Esc lets go of the line: the cursor goes back to the end, said aloud, and the line lets go of the focus", () => {
  const s = plAfter(playlistPane(), { type: "row-focus", key: B + "#0" }).state;
  const { state, effects } = plAfter(s, { type: "row-key", key: B + "#0", act: { type: "let-go" } });
  assertEquals([effects, state.cursor, state.insertion], [[{ type: "blur", key: B + "#0" }, said(endCursor(), true)], endCursor(), "end"]);
});

Deno.test("the focus put back after an edit selects the line it lands on; after Undo or Redo it keeps the cursor, once", () => {
  // Selected at once: a line that has the focus already (a moved one) takes no new focus to say so.
  const follow = plAfter(playlistPane(), { type: "refocus", at: 2, follow: true, onRow: false });
  assertEquals([follow.effects, follow.state.cursor, follow.state.tabStop, follow.state.stepped], [[said(cursorAfter(2), false)], cursorAfter(2), B + "#0", B + "#0"]);
  assertEquals(plAfter(follow.state, { type: "row-focus", key: B + "#0" }).effects, [said(cursorAfter(2), false)]);
  // Past the end: the last line.
  assertEquals(plAfter(playlistPane(), { type: "refocus", at: 9, follow: true, onRow: false }).effects, [said(cursorAfter(3), false)]);
  const kept = plAfter(playlistPane(cursorBefore(1)), { type: "refocus", at: 2, follow: false, onRow: false }, { type: "row-focus", key: B + "#0" });
  assertEquals([kept.effects, kept.state.cursor, kept.state.kept], [[], cursorBefore(1), null]);
  // The next focus on it is the user's again.
  assertEquals(plAfter(kept.state, { type: "row-focus", key: B + "#0" }).effects, [said(cursorAfter(2), false)]);
  // Another line's focus, before the asked one lands, follows, and the hold is gone.
  const other = plAfter(playlistPane(cursorBefore(1)), { type: "refocus", at: 2, follow: false, onRow: false }, { type: "row-focus", key: C + "#0" }, { type: "row-focus", key: B + "#0" });
  assertEquals(other.effects, [said(cursorAfter(3), false), said(cursorAfter(2), false)]);
});

Deno.test("after Undo or Redo with the focus on the landed line's row already, nothing is held: the next focus on it moves the cursor", () => {
  // The focus is on B's row, the Tab stop; Undo puts back its cursor, and the focus lands on B again: its node
  // stays, so no focus event comes, and none may be swallowed later.
  const focused = plAfter(playlistPane(), { type: "row-focus", key: B + "#0" }, { type: "cursor", cursor: cursorBefore(1) }).state;
  const undone = plAfter(focused, { type: "refocus", at: 2, follow: false, onRow: true });
  assertEquals([undone.effects, undone.state.cursor, undone.state.kept, undone.state.tabStop], [[], cursorBefore(1), null, B + "#0"]);
  // Tab away and back onto it: the cursor follows, the first time.
  assertEquals(plAfter(undone.state, { type: "row-focus", key: B + "#0" }).effects, [said(cursorAfter(2), false)]);
  // On a button in it (not the row), or on another line's row, the landed row takes a new focus: that one is held.
  const button = plAfter(focused, { type: "refocus", at: 2, follow: false, onRow: false }, { type: "row-focus", key: B + "#0" });
  const other = plAfter(plAfter(playlistPane(), { type: "row-focus", key: C + "#0" }).state, { type: "cursor", cursor: cursorBefore(1) }, { type: "refocus", at: 2, follow: false, onRow: true }, { type: "row-focus", key: B + "#0" });
  assertEquals([button.effects, button.state.cursor, other.effects, other.state.cursor], [[], cursorBefore(1), [], cursorBefore(1)]);
});

Deno.test("the page's cursor fed to the pane draws its marker, and tells the page nothing back", () => {
  const { state, effects } = plAfter(playlistPane(), { type: "cursor", cursor: cursorBefore(1) });
  const same = plUpdate(state, { type: "cursor", cursor: state.cursor });
  assertEquals([effects, state.insertion, playlistPane().insertion, same.state === state], [[], 1, "end", true]);
});

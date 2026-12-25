/// <reference lib="deno.ns" />
// Deno.test's types; deno.json leaves deno.ns out so browser code can't use Deno
// Up next's panel (upNext.ts) as a pure update: what each action makes of the state and which effects
// it asks for. The panel on a page, with its rows, menus, Clear and swipes, is queueRows.test.ts.
import { assertEquals } from "./fakeNode.ts";
import { type Action, clearAsk, type Effect, initial, menuEntries, type State, type Synced, update } from "../static/js/upNext.ts";
import { swipeBegan, swipeEnd, swipeMoved, swipeShown } from "../static/js/trackRow.ts";
import type { ApiTrack } from "../types/api.d.ts";

const A = "sha256:a", B = "sha256:b", C = "sha256:c";
const track = (hash: string, more: Partial<ApiTrack> = {}): ApiTrack => ({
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
  ...more,
});

function synced(queue: string[], tracks: ApiTrack[] = [track(A), track(B, { marks: ["liked"] }), track(C)]): Synced {
  return {
    queue,
    player: { state: "playing", now: null, queue, output: null, muted: null, preview: null },
    tracks: new Map(tracks.map((t) => [t.hash, t])),
    macros: [],
    notation: "camelot",
  };
}

const start = (queue: string[]): State => initial(synced(queue), {}).state;

/** The state and effects after `actions`, one after the other, from `state`. */
function after(state: State, ...actions: Action[]): { state: State; effects: Effect[] } {
  const effects: Effect[] = [];
  for (const action of actions) {
    const step = update(state, action);
    state = step.state;
    effects.push(...step.effects);
  }
  return { state, effects };
}

Deno.test("Clear asks first over 5 songs only", () => {
  assertEquals([clearAsk(5), clearAsk(6)?.text], [null, "This removes 6 songs from Up next."]);
});

Deno.test("Clear clears the Up next it is given at once with 5 songs or fewer, and nothing when it is empty", () => {
  const s = start([A]);
  assertEquals(after(s, { type: "clear", queue: [A, B] }).effects, [{ type: "edit", expect: [A, B], next: [], label: "Cleared Up next" }]);
  assertEquals(after(s, { type: "clear", queue: [] }).effects, []);
});

Deno.test("Clear over 5 songs asks with a confirm, and its OK clears what was asked about", () => {
  const six = [A, B, C, A, B, C];
  const asked = after(start(six), { type: "clear", queue: six }).effects;
  assertEquals(asked, [{
    type: "confirm",
    title: "Clear Up next?",
    text: "This removes 6 songs from Up next.",
    ok: "Clear",
    yes: { type: "clear-confirmed", queue: six },
  }]);
  assertEquals(after(start(six), (asked[0] as { yes: Action }).yes).effects, [{ type: "edit", expect: six, next: [], label: "Cleared Up next" }]);
});

Deno.test("a row's menu edits: Move to next but on the first row, Remove, and the steps with room; no steps for one song", () => {
  const labels = (queue: string[], at: number) => menuEntries(queue, at).map((e) => e.label);
  assertEquals([labels([A, B, C], 0), labels([A, B, C], 2), labels([A], 0)], [
    ["Remove from Up next", "Move down (Alt+↓)"],
    ["Move to next", "Remove from Up next", "Move up (Alt+↑)"],
    ["Remove from Up next"],
  ]);
  assertEquals(menuEntries([A, B, C], 1).map((e) => e.act), [
    { type: "move-to-next", expect: [A, B, C], at: 1 },
    { type: "remove", expect: [A, B, C], at: 1 },
    { type: "move", expect: [A, B, C], from: 1, to: 0 },
    { type: "move", expect: [A, B, C], from: 1, to: 2 },
  ]);
});

Deno.test("opening a row's menu marks the row open and asks for the menu with its edits; its close clears it", () => {
  const opened = after(start([A, B, A]), { type: "row-open", key: A + "#1", anchor: "more" });
  assertEquals([opened.state.open, opened.effects.map((e) => e.type === "menu" ? [e.at, e.compact, e.track.hash, e.extra.length] : e.type)], [A + "#1", [[2, false, A, 3]]]);
  assertEquals(after(opened.state, { type: "menu-closed", key: B + "#0" }).state.open, A + "#1"); // another menu's close
  assertEquals(after(opened.state, { type: "menu-closed", key: A + "#1" }).state.open, null);
});

Deno.test("Alt-moves edit by the row's index, and a key on a row that went away does nothing", () => {
  const s = start([A, B, C]);
  assertEquals(after(s, { type: "row-key", key: A + "#0", act: { type: "move", to: 1 } }).effects, [{ type: "edit", expect: [A, B, C], next: [B, A, C], label: 'Moved "Song A"' }]);
  assertEquals(after(s, { type: "row-key", key: C + "#1", act: { type: "move", to: 1 } }).effects, []);
});

Deno.test("the heart and the mark keys act on the marks the row shows", () => {
  const s = start([A, B]);
  const marks = (key: string) => after(s, { type: "row-like", key }).effects.map((e) => e.type === "mark" ? [e.track.hash, e.mark, e.on] : e.type);
  assertEquals([marks(A + "#0"), marks(B + "#0")], [[[A, "liked", true]], [[B, "liked", false]]]);
});

Deno.test("a quick button waits for its request: a second press meanwhile asks nothing, and its answer frees it", () => {
  const key = A + "#0";
  const first = after(start([A]), { type: "row-quick", key, quick: "next" });
  assertEquals([first.state.busy, first.effects.length], [{ [key]: ["next"] }, 1]);
  assertEquals(after(first.state, { type: "row-quick", key, quick: "next" }).effects, []);
  assertEquals(after(first.state, { type: "quick-done", key, quick: "next" }).state.busy, {});
  // A key's request has no button to show it: it is never held.
  assertEquals(after(start([A]), { type: "row-key", key, act: { type: "queue", which: "next" } }).effects.map((e) => e.type === "queue" && e.busy), [false]);
});

Deno.test("a swipe locks to an axis after 10px, follows up to 160px, and commits past 96px when not too steep", () => {
  const s = swipeBegan("k", 1, 300, 20);
  assertEquals(swipeShown(swipeMoved(s, 295, 20, "left")), null); // too short to tell
  assertEquals(swipeMoved(s, 295, 60, "left"), null); // a scroll
  const far = swipeMoved(s, 100, 30, "left")!;
  assertEquals([swipeShown(far), swipeEnd(far)], [{ dx: 160, armed: true }, { commit: true, moved: true }]);
  const short = swipeMoved(s, 250, 20, "left")!;
  assertEquals([swipeShown(short), swipeEnd(short)], [{ dx: 50, armed: false }, { commit: false, moved: true }]);
  const wrong = swipeMoved(s, 400, 20, "left")!; // to the right on a swipe to the left
  assertEquals([swipeShown(wrong), swipeEnd(wrong)], [{ dx: 0, armed: false }, { commit: false, moved: false }]);
});

Deno.test("a swipe on the panel removes its row by index; another finger, and a swipe whose row went, do nothing", () => {
  const s = start([A, B, A]);
  const key = A + "#1";
  const swiped = after(
    s,
    { type: "row-swipe-began", key, pointerId: 1, x: 300, y: 0 },
    { type: "row-swipe-began", key: B + "#0", pointerId: 2, x: 300, y: 0 },
    { type: "row-swipe-moved", key: B + "#0", pointerId: 2, x: 0, y: 0 },
    { type: "row-swipe-moved", key, pointerId: 1, x: 150, y: 0 },
    { type: "row-swipe-ended", key, pointerId: 1 },
  );
  assertEquals([swiped.state.swipe, swiped.state.swiped, swiped.effects], [null, true, [{ type: "edit", expect: [A, B, A], next: [A, B], label: 'Removed "Song A"' }]]);
  const gone = after(s, { type: "row-swipe-began", key, pointerId: 1, x: 300, y: 0 }, { type: "synced", ...synced([A, B]) });
  assertEquals(gone.state.swipe, null);
});

Deno.test("the click a browser gives after a swipe opens nothing, and the next one does", () => {
  const key = A + "#0";
  const s = after(start([A]), { type: "row-swipe-began", key, pointerId: 1, x: 300, y: 0 }, { type: "row-swipe-moved", key, pointerId: 1, x: 250, y: 0 }, {
    type: "row-swipe-ended",
    key,
    pointerId: 1,
  }).state;
  const click = after(s, { type: "row-open", key, anchor: "row" });
  assertEquals([click.effects, after(click.state, { type: "row-open", key, anchor: "row" }).effects.map((e) => e.type)], [[], ["menu"]]);
});

Deno.test("the end of the list coming into view draws 60 rows more", () => {
  const many = Array.from({ length: 130 }, () => A);
  const s = start(many);
  assertEquals([s.shown, after(s, { type: "more" }).state.shown, after(s, { type: "more" }, { type: "more" }).state.shown], [60, 120, 180]);
});

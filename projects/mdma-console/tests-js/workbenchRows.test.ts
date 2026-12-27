/// <reference lib="deno.ns" />
// Deno.test's types; deno.json leaves deno.ns out so browser code can't use Deno
// The workbench's library pane as data (workbenchRows.ts, #274 S4.2): what its update makes of the list
// model's effects. Its tool button, a swipe to the right and its menu's Add add the row's track; the page
// (workbench.js) adds it at the insertion cursor, which workbench.test.ts covers on the page.
import { Browser, install } from "./fakeBrowser.ts";
import { assertEquals } from "./fakeNode.ts";
import type { ApiTrack } from "../types/api.d.ts";

install(new Browser());
const { initial } = await import("../static/js/rowPane.ts");
const { LIB_KIND, libUpdate } = await import("../static/js/workbenchRows.ts");
type State = import("../static/js/rowPane.ts").State;
type LibAction = import("../static/js/workbenchRows.ts").LibAction;
type LibEffect = import("../static/js/workbenchRows.ts").LibEffect;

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
  assertEquals([k.listId, k.order, k.previews, k.tool, k.quick], ["wb-lib", { kind: "sorted" }, true, { icon: "plus", label: "Add" }, { label: "Add", icon: "plus", dir: "right", does: "owner" }]);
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

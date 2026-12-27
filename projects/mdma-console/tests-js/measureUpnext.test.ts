/// <reference lib="deno.ns" />
// The Up next measurement's plan (measure/upnextPlan.ts): the queues it installs, the restore, the
// refusals that keep it off a playing node, and its stats.
import { assertEquals } from "./fakeNode.ts";
import {
  altMoves,
  compare,
  fill,
  lengths,
  oneRowEdits,
  oneRowTarget,
  playbackRefusals,
  PLANS,
  sampleName,
  SCENARIOS,
  TARGETS,
  type Result,
  refusals,
  lateEdit,
  missedEdit,
  queueDifference,
  restoreFrom,
  sameQueue,
  summarize,
  table,
} from "../measure/upnextPlan.ts";

const throws = (fn: () => unknown, part: string) => {
  try {
    fn();
  } catch (e) {
    assertEquals(String(e).includes(part), true);
    return;
  }
  throw new Error("expected a throw: " + part);
};

Deno.test("the lengths are 60, the library's count, 1,000 and 10,000, shortest first, each once", () => {
  assertEquals(lengths(412), [60, 412, 1000, 10000]);
  assertEquals(lengths(1000), [60, 1000, 10000]);
  assertEquals(lengths(0), [60, 1000, 10000]);
});

Deno.test("a fill repeats the catalogue in its order to reach the length", () => {
  assertEquals(fill(["a", "b", "c"], 7), ["a", "b", "c", "a", "b", "c", "a"]);
  assertEquals(fill(["a", "b", "c"], 2), ["a", "b"]);
  throws(() => fill([], 3), "empty");
});

/** The rows' keys as both row implementations give them: `hash#nth`, the nth row of that hash. */
const keys = (q: string[]) => {
  const seen = new Map<string, number>();
  return q.map((h) => {
    const nth = seen.get(h) ?? 0;
    seen.set(h, nth + 1);
    return h + "#" + nth;
  });
};
const changedKeys = (a: string[], b: string[]) => keys(a).filter((k, i) => k !== keys(b)[i]).length;

/** The rows a target draws of `base`: the first `n`, as the panel draws a page of them (upNext.ts PAGE). */
const window = (base: string[], n = 60) => base.slice(0, n).map((hash, at) => ({ at, hash }));
/** How many of the drawn rows' keys the edit changes (keys are `hash#nth` over the whole queue). */
const changedDrawnKeys = (a: string[], b: string[], drawn: { at: number }[]) => {
  const [ka, kb] = [keys(a), keys(b)];
  return drawn.filter((d) => ka[d.at] !== kb[d.at]).length;
};
const catalogueOf = (n: number) => Array.from({ length: n }, (_, i) => "t" + i);

Deno.test("the one-row change edits a row the target draws, and re-keys no other drawn row, whatever the queue repeats", () => {
  const cat = ["a", "b", "c", "d"];
  const bases = [fill(cat, 3), fill(cat, 4), fill(cat, 60), fill(cat, 10), ["a", "a", "a"], ["a", "b", "a", "b"]];
  for (const base of bases) {
    for (const drawn of [window(base), window(base, 3)]) {
      const { at, other } = oneRowTarget(base, drawn, cat, "the panel");
      const [edit] = oneRowEdits(base, at, other, 1);
      assertEquals(drawn.some((d) => d.at === at), true);
      assertEquals(changedDrawnKeys(edit.expect, edit.next, drawn), 1);
      assertEquals(edit.next.filter((h, i) => h !== base[i]).length, 1);
    }
  }
});

Deno.test("a queue longer than the catalogue gets its one-row change in the drawn window: 1,000 and 10,000 rows over 201 and 1,201 tracks", () => {
  for (const tracks of [201, 1201]) {
    const cat = catalogueOf(tracks);
    for (const n of [1000, 10000]) {
      const base = fill(cat, n);
      const drawn = window(base);
      const { at, other } = oneRowTarget(base, drawn, cat, "the panel");
      // The second row, given a track the window does not hold: only that drawn row changes.
      assertEquals([at, drawn.some((d) => d.hash === other)], [1, false]);
      const [edit] = oneRowEdits(base, at, other, 1);
      assertEquals(changedDrawnKeys(edit.expect, edit.next, drawn), 1);
    }
  }
});

Deno.test("the one-row change takes the second drawn row when nothing repeats, with a track the window lacks when there is one", () => {
  assertEquals(oneRowTarget(["a", "b", "c"], window(["a", "b", "c"]), ["a", "b", "c", "d"], "the panel"), { at: 1, other: "d" });
  // A window holding the whole catalogue: a track with no drawn copy after the row, so no drawn row after it re-keys.
  assertEquals(oneRowTarget(["a", "b", "c"], window(["a", "b", "c"]), ["a", "b", "c"], "the panel"), { at: 1, other: "a" });
  const repeated = fill(["a", "b", "c"], 9);
  assertEquals(oneRowTarget(repeated, window(repeated), ["a", "b", "c"], "the panel"), { at: 7, other: "a" });
  // A window that is not the top of Up next (the view's, scrolled): rows by their queue index.
  assertEquals(oneRowTarget(repeated, [{ at: 4, hash: "b" }, { at: 5, hash: "c" }], ["a", "b", "c"], "the view"), { at: 5, other: "a" });
});

Deno.test("no drawn row that can take the change, too few drawn rows, or drawn rows the fill does not hold fail, naming the target", () => {
  throws(() => oneRowTarget(["a", "b"], window(["a", "b"], 1), ["a", "b"], "the full player's Up next panel"), "the full player's Up next panel draws 1 row: a one-row change needs two");
  throws(() => oneRowTarget(["a", "a"], window(["a", "a"]), ["a"], "the Up next view"), "no row the Up next view draws");
  throws(() => oneRowTarget(["a", "b"], [{ at: 0, hash: "a" }, { at: 1, hash: "x" }], ["a", "b"], "the panel"), "the panel draws x at row 1, where the fill holds b");
  throws(() => oneRowTarget(["a", "b"], [{ at: 0, hash: "a" }, { at: 2, hash: "b" }], ["a", "b"], "the panel"), "the panel draws b at row 2, where the fill holds nothing");
});

Deno.test("one-row edits change the row and put it back, each expecting the one before", () => {
  const edits = oneRowEdits(["a", "b", "c"], 2, "x", 3);
  assertEquals(edits, [
    { expect: ["a", "b", "c"], next: ["a", "b", "x"] },
    { expect: ["a", "b", "x"], next: ["a", "b", "c"] },
    { expect: ["a", "b", "c"], next: ["a", "b", "x"] },
  ]);
  for (let i = 1; i < edits.length; i++) assertEquals(edits[i].expect, edits[i - 1].next);
  throws(() => oneRowEdits(["a", "b"], 1, "b", 1), "differ");
});

Deno.test("Alt-moves swap the top two rows by key and back, an even count ending where it began", () => {
  const moves = altMoves(["a", "b", "c"], 4);
  assertEquals(
    moves.map((m) => [m.at, m.key, m.next.join("")]),
    [
      [1, "ArrowUp", "bac"],
      [0, "ArrowDown", "abc"],
      [1, "ArrowUp", "bac"],
      [0, "ArrowDown", "abc"],
    ],
  );
  for (let i = 1; i < moves.length; i++) assertEquals(moves[i].expect, moves[i - 1].next);
  // Equal top rows would swap into the same queue: no change, nothing drawn, a sample of nothing.
  throws(() => altMoves(["a", "a", "b"], 1), "two different top rows");
});

Deno.test("the restore starts from the node's queue when it is the one last set, and leaves the saved one as it is", () => {
  const saved = ["s1", "s2"];
  assertEquals(restoreFrom(saved, ["a", "b"], ["a", "b"]), { expect: ["a", "b"], next: saved });
  assertEquals(restoreFrom(saved, ["s1", "s2"], ["a"]), null);
  assertEquals(restoreFrom([], ["a"], ["a"]), { expect: ["a"], next: [] });
  throws(() => restoreFrom(saved, ["z"], ["a", "b"]), "not the one the harness last set");
});

Deno.test("a cut-off edit has landed when the node holds its queue, not yet while it holds the one before, else Up next changed", () => {
  const pending = { expect: ["s1"], next: ["a", "b"] };
  assertEquals(lateEdit(["a", "b"], pending), "landed");
  assertEquals(lateEdit(["s1"], pending), "not yet");
  assertEquals(lateEdit(["z"], pending), "other");
});

Deno.test("a queue's difference names the rows from the first that differs, what they hold and what was expected", () => {
  assertEquals(queueDifference(["a", "b"], ["a", "b"]), "");
  assertEquals(queueDifference(["a", "b", "c"], ["b", "a", "c"]), "rows 0-1 hold a, b where b, a were expected");
  assertEquals(queueDifference(["a", "x", "c"], ["a", "b", "c"]), "row 1 holds x where b was expected");
  // At most three rows are named; hashes by their first 8 hex digits.
  assertEquals(queueDifference(["sha256:0123456789", "b", "c", "d", "e"], ["e", "d", "c", "b", "a"]), "rows 0-2 hold 01234567, b, c where e, d, c were expected");
  assertEquals(queueDifference(["a"], ["a", "b"]), "1 row where 2 were expected; row 1 holds nothing where b was expected");
});

Deno.test("an edit is missed when the node did not take it or the page's Up next is not its queue, and says which", () => {
  const edit = { expect: ["a", "b"], next: ["b", "a"] };
  assertEquals(missedEdit(true, ["b", "a"], edit), null);
  assertEquals(missedEdit(true, ["a", "b"], edit), "the console's Up next (2 rows) is still the queue from before the edit: rows 0-1 hold a, b where b, a were expected");
  assertEquals(missedEdit(false, ["a", "b"], edit), "the node did not take it (no 2xx answer), the console's Up next (2 rows) is still the queue from before the edit: rows 0-1 hold a, b where b, a were expected");
  assertEquals(missedEdit(true, ["b"], edit), "the console's Up next (1 row) is neither the queue it asked for nor the one before it: 1 row where 2 were expected; row 1 holds nothing where a was expected");
  assertEquals(missedEdit(false, ["b", "a"], edit), "the node did not take it (no 2xx answer), though the console's Up next is the queue it asked for");
});

Deno.test("queues are the same when they hold the same hashes in the same order", () => {
  assertEquals(sameQueue(["a", "b"], ["a", "b"]), true);
  assertEquals(sameQueue(["a", "b"], ["b", "a"]), false);
  assertEquals(sameQueue(["a"], ["a", "a"]), false);
});

Deno.test("the harness refuses a playing node, a preview, and a queue it could not put back", () => {
  const cat = ["a", "b", "c"];
  assertEquals(refusals({ state: "idle", queue: ["a", "a"] }, cat), []);
  assertEquals(refusals({ state: "paused", queue: [], preview: null }, cat), []);
  assertEquals(refusals({ state: "playing", queue: [] }, cat).length, 1);
  assertEquals(refusals({ state: "paused", queue: [], preview: { back_to: "a" } }, cat).length, 1);
  const gone = refusals({ state: "idle", queue: ["a", "zz", "zz"] }, cat);
  assertEquals(gone.length, 1);
  assertEquals(gone[0].includes("1 track(s)") && gone[0].includes("zz"), true);
  assertEquals(refusals({ state: "idle", queue: [] }, ["a", "a"]).length, 1);
  assertEquals(playbackRefusals({ state: "paused", queue: ["zz"] }), []);
  assertEquals(playbackRefusals({ state: "playing", queue: [] }).length, 1);
});


Deno.test("median and nearest-rank p95", () => {
  const twenty = Array.from({ length: 20 }, (_, i) => 20 - i); // 20..1
  assertEquals(summarize(twenty), { n: 20, median: 10.5, p95: 19, min: 1, max: 20 });
  assertEquals(summarize([3, 1, 2]), { n: 3, median: 2, p95: 3, min: 1, max: 3 });
  assertEquals(summarize([5]).p95, 5);
  throws(() => summarize([]), "no samples");
});

const result = (label: string, series: Result["series"]): Result => ({ label, node: "n", asset: "t", cpuThrottle: 1, at: "now", series });

Deno.test("each target's rows are read from its own Up next list: the view's from its queue list, not from Recently played below it", () => {
  assertEquals([PLANS.panel.place.rows, PLANS["closed-panel"].place.rows, PLANS.view.place.rows], ["#player [data-queue]", "#player [data-queue]", "#view .qview"]);
  // The view's samples still watch its whole root.
  assertEquals(PLANS.view.place.region, "#view");
});

Deno.test("the table names each series' target and marks a redraw over 16 ms at p95, never a first draw", () => {
  const out = table(
    result("dom", [
      { target: "view", rows: 60, scenario: "first-draw", ms: [40, 40] },
      { target: "view", rows: 60, scenario: "no-change", ms: [10, 17] },
      { target: "panel", rows: 60, scenario: "one-row", ms: [10, 16] },
    ]),
  ).split("\n");
  assertEquals(out[1].includes("target"), true);
  assertEquals([out[2].includes("view"), out[2].includes("over")], [true, false]);
  assertEquals(out[3].includes("over 16 ms"), true);
  assertEquals([out[4].includes("panel"), out[4].includes("over")], [true, false]);
});

Deno.test("a comparison pairs series by target, length and scenario, lists every one of both, with b's p95 over a's", () => {
  const a = result("dom", [
    { target: "panel", rows: 60, scenario: "no-change", ms: [2, 4] },
    { target: "view", rows: 60, scenario: "no-change", ms: [80, 80] },
  ]);
  const b = result("utsikt", [
    { target: "view", rows: 60, scenario: "no-change", ms: [40, 40] },
    { target: "panel", rows: 60, scenario: "no-change", ms: [1, 2] },
    { target: "panel", rows: 1000, scenario: "alt-move", ms: [20] },
  ]);
  const out = compare(a, b).split("\n");
  assertEquals(out.length, 6);
  // The panel's against the panel's, the view's against the view's: never one target's against the other's.
  assertEquals(out[3].includes("panel") && out[3].includes("0.50x"), true);
  assertEquals(out[4].includes("view") && out[4].includes("0.50x"), true);
  assertEquals(out[5].includes("panel") && out[5].includes("missing") && out[5].includes("over 16 ms"), true);
});

Deno.test("a comparison refuses a file measured before the targets were apart: its samples mix the panel and the view", () => {
  const old = { ...result("dom", []), series: [{ rows: 60, scenario: "no-change", ms: [2] }] } as unknown as Result;
  const now = result("utsikt", [{ target: "panel", rows: 60, scenario: "no-change", ms: [1] }]);
  throws(() => compare(old, now), "dom: its series name no target");
  throws(() => compare(now, old), "measure it again");
});

Deno.test("the panel is measured on a route that draws no queue, without a first draw, and only its no-change may change nothing", () => {
  assertEquals(TARGETS, ["panel", "closed-panel", "view"]);
  assertEquals(PLANS.panel.place, { route: "#/settings", region: "#player [data-queue]", rows: "#player [data-queue]", player: "open", shown: true, queueView: false });
  assertEquals(PLANS.panel.scenarios, ["no-change", "one-row", "alt-move"]);
  assertEquals(PLANS.panel.mayStayUnchanged, ["no-change"]);
  assertEquals(typeof PLANS.panel.notApplicable["first-draw"], "string");
  // Every scenario is either measured or said not to apply, for every target.
  for (const t of TARGETS) for (const s of SCENARIOS) assertEquals(PLANS[t].scenarios.includes(s) !== (PLANS[t].notApplicable[s] !== undefined), true);
});

Deno.test("the closed panel alone is the panel with the player closed, on a route with no track list: what it adds to the view", () => {
  assertEquals(PLANS["closed-panel"].place, { route: "#/settings", region: "#player [data-queue]", rows: "#player [data-queue]", player: "closed", shown: false, queueView: false });
  assertEquals(PLANS["closed-panel"].scenarios, ["no-change", "one-row"]);
  assertEquals(PLANS["closed-panel"].mayStayUnchanged, ["no-change"]);
  assertEquals(Object.keys(PLANS["closed-panel"].notApplicable), ["first-draw", "alt-move"]);
});

Deno.test("the view is the queue route with the closed panel beside it, as a user on #/queue gets it, with all four scenarios, each but its no-change redraw (utsikt's, since S2) required to change it", () => {
  assertEquals(PLANS.view.place, { route: "#/queue", region: "#view", rows: "#view .qview", player: "closed", shown: true, queueView: true });
  assertEquals(PLANS.view.name.includes("closed player's panel"), true);
  assertEquals(PLANS.view.scenarios, SCENARIOS);
  assertEquals(PLANS.view.mayStayUnchanged, ["no-change"]);
});

Deno.test("a sample is named by its target, its scenario and which sample or warm-up it is", () => {
  assertEquals(sampleName("view", "one-row", 0, 3, 20), "view one-row warm-up 1 of 3");
  assertEquals(sampleName("panel", "alt-move", 7, 3, 20), "panel alt-move sample 5 of 20");
});

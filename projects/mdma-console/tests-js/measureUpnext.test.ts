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
  otherThan,
  type Result,
  refusals,
  restoreEdit,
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

Deno.test("one-row edits change the second row and put it back, each expecting the one before", () => {
  const edits = oneRowEdits(["a", "b", "c"], "x", 3);
  assertEquals(edits, [
    { expect: ["a", "b", "c"], next: ["a", "x", "c"] },
    { expect: ["a", "x", "c"], next: ["a", "b", "c"] },
    { expect: ["a", "b", "c"], next: ["a", "x", "c"] },
  ]);
  for (let i = 1; i < edits.length; i++) assertEquals(edits[i].expect, edits[i - 1].next);
  throws(() => oneRowEdits(["a", "b"], "b", 1), "differ");
  throws(() => oneRowEdits(["a"], "x", 1), "two rows");
});

Deno.test("the other track for a one-row change is a catalogue hash that differs", () => {
  assertEquals(otherThan(["b", "b", "c"], "b"), "c");
  throws(() => otherThan(["b"], "b"), "two distinct");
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
});

Deno.test("the restore puts the saved queue back from the one last installed", () => {
  assertEquals(restoreEdit(["s1", "s2"], ["a", "b", "c"]), { expect: ["a", "b", "c"], next: ["s1", "s2"] });
  assertEquals(restoreEdit([], ["a"]), { expect: ["a"], next: [] });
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
});

Deno.test("median and nearest-rank p95", () => {
  const twenty = Array.from({ length: 20 }, (_, i) => 20 - i); // 20..1
  assertEquals(summarize(twenty), { n: 20, median: 10.5, p95: 19, min: 1, max: 20 });
  assertEquals(summarize([3, 1, 2]), { n: 3, median: 2, p95: 3, min: 1, max: 3 });
  assertEquals(summarize([5]).p95, 5);
  throws(() => summarize([]), "no samples");
});

const result = (label: string, series: Result["series"]): Result => ({ label, node: "n", asset: "t", cpuThrottle: 1, at: "now", series });

Deno.test("the table marks a redraw over 16 ms at p95, never a first draw", () => {
  const out = table(
    result("dom", [
      { rows: 60, scenario: "first-draw", ms: [40, 40] },
      { rows: 60, scenario: "no-change", ms: [10, 17] },
      { rows: 60, scenario: "one-row", ms: [10, 16] },
    ]),
  ).split("\n");
  assertEquals(out[2].includes("over"), false);
  assertEquals(out[3].includes("over 16 ms"), true);
  assertEquals(out[4].includes("over"), false);
});

Deno.test("a comparison lists every series of both, with b's p95 over a's", () => {
  const a = result("dom", [{ rows: 60, scenario: "no-change", ms: [2, 4] }]);
  const b = result("utsikt", [
    { rows: 60, scenario: "no-change", ms: [1, 2] },
    { rows: 1000, scenario: "alt-move", ms: [20] },
  ]);
  const out = compare(a, b).split("\n");
  assertEquals(out.length, 5);
  assertEquals(out[3].includes("0.50x"), true);
  assertEquals(out[4].includes("missing") && out[4].includes("over 16 ms"), true);
});

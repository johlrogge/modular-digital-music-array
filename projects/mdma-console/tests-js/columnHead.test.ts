/// <reference lib="deno.ns" />
// Deno.test's types; deno.json leaves deno.ns out so browser code can't use Deno
// The track list header on utsikt (columnHead.ts): its column resizers as a pure update, and the view
// drawn on an in-memory page, its pointer and keys giving data (utsikt's "Column resizer").
import { assertEquals } from "./fakeNode.ts";
import { type ColAct, type Cols, colsUpdate, columnHead, emptyCols, type Sort, type SortAct } from "../static/js/columnHead.ts";
import { columnsFor } from "../static/js/trackListLogic.js";
import { renderer } from "../static/js/ui/reconcile.ts";
import { FakeDocument, type FakeElement } from "./ui/dom.ts";

/** Up next's columns: art, title, bpm, key, energy, duration, actions. */
const SHOWN = columnsFor("queue");

/** The columns measured as drawn: title 300, bpm 64, key 72, energy 72, duration 56. */
function measured(widths: Record<string, number> = {}): Cols {
  let c = emptyCols(widths);
  for (const [id, px] of Object.entries({ art: 44, title: 300, bpm: 64, key: 72, energy: 72, duration: 56 })) {
    c = colsUpdate(c, { type: "col-measured", id, px }, SHOWN).cols;
  }
  return c;
}

/** The cols after `acts`, and whether any of them asked to keep the widths. */
function after(c: Cols, ...acts: ColAct[]): { cols: Cols; saves: boolean[] } {
  const saves: boolean[] = [];
  for (const a of acts) {
    const step = colsUpdate(c, a, SHOWN);
    c = step.cols;
    saves.push(step.save);
  }
  return { cols: c, saves };
}

Deno.test("a drag on a divider trades width with the next column, from the widths as the drag began, and keeps them on letting go", () => {
  const { cols, saves } = after(
    measured(),
    { type: "col-resize-began", id: "bpm", pointerId: 1, x: 100 },
    { type: "col-resize-moved", pointerId: 1, x: 105 },
    { type: "col-resize-moved", pointerId: 1, x: 110 },
    { type: "col-resize-ended", pointerId: 1 },
  );
  // bpm 64 + 10, key 72 - 10: the second move counts from where the drag began, not from the first move.
  assertEquals([cols.widths, cols.resize, saves], [{ bpm: 74, key: 62 }, null, [false, false, false, true]]);
});

Deno.test("a divider stops where either column would go under its minimum; title gives or takes the room and is never stored", () => {
  const far = after(measured(), { type: "col-resize-began", id: "bpm", pointerId: 1, x: 100 }, { type: "col-resize-moved", pointerId: 1, x: 400 });
  const title = after(measured(), { type: "col-resize-began", id: "title", pointerId: 1, x: 100 }, { type: "col-resize-moved", pointerId: 1, x: 90 });
  assertEquals([far.cols.widths, title.cols.widths], [{ bpm: 88, key: 48 }, { bpm: 74 }]);
});

Deno.test("only the pointer that began a resize moves or ends it, and a second press starts none", () => {
  const { cols, saves } = after(
    measured(),
    { type: "col-resize-began", id: "bpm", pointerId: 1, x: 100 },
    { type: "col-resize-began", id: "key", pointerId: 2, x: 200 },
    { type: "col-resize-moved", pointerId: 2, x: 230 },
    { type: "col-resize-ended", pointerId: 2 },
  );
  assertEquals([cols.widths, cols.resize?.id, saves], [{}, "bpm", [false, false, false, false]]);
});

Deno.test("a column with no partner to trade with resizes nothing, and neither does one not yet measured", () => {
  const none = after(measured(), { type: "col-resize-began", id: "duration", pointerId: 1, x: 0 }, { type: "col-stepped", id: "duration", by: 8 });
  const unmeasured = after(emptyCols({}), { type: "col-stepped", id: "bpm", by: 8 });
  assertEquals([none.cols.resize, none.cols.widths, none.saves, unmeasured.cols.widths, unmeasured.saves], [null, {}, [false, false], {}, [false]]);
});

Deno.test("each arrow key's step counts, even two before the columns are measured again, and each is kept", () => {
  const { cols, saves } = after(measured(), { type: "col-stepped", id: "key", by: 8 }, { type: "col-stepped", id: "key", by: 8 });
  assertEquals([cols.widths, cols.px.key, cols.px.energy, saves], [{ key: 88, energy: 56 }, 88, 56, [true, true]]);
});

Deno.test("Enter puts a column back to its default and keeps that; one at its default changes nothing", () => {
  const stored = measured({ bpm: 90, key: 60 });
  const reset = after(stored, { type: "col-reset", id: "bpm" });
  const again = after(reset.cols, { type: "col-reset", id: "bpm" });
  assertEquals([reset.cols.widths, reset.saves, again.cols === reset.cols, again.saves], [{ key: 60 }, [true], true, [false]]);
});

Deno.test("a measure that says the width already known changes nothing", () => {
  const c = measured();
  assertEquals(colsUpdate(c, { type: "col-measured", id: "bpm", px: 64 }, SHOWN).cols === c, true);
});

/** The header for `c`, drawn on a fake page: its actions are collected. */
function drawn(c: Cols, handle = true, sort: Sort | null = null, shown = SHOWN) {
  const doc = new FakeDocument();
  const root = doc.createElement("div");
  const acts: (ColAct | SortAct)[] = [];
  renderer<ColAct | SortAct>(root, doc, (a) => acts.push(a))([columnHead<ColAct>(shown, c, { handle, sort })]);
  const rz = (id: string) => root.all("div").find((e) => e.getAttribute("class") === "rz" && e.getAttribute("data-col") === id) as FakeElement;
  return { doc, root, acts, rz };
}

Deno.test("a divider is drawn only where its column has a partner: a separator in the Tab order that tells its width", () => {
  const { root, rz } = drawn(measured());
  const ids = root.all("div").filter((e) => e.getAttribute("role") === "separator").map((e) => e.getAttribute("data-col"));
  const bpm = rz("bpm");
  const attrs = ["role", "aria-orientation", "aria-label", "tabindex", "aria-valuenow", "aria-valuemin", "aria-valuemax", "aria-valuetext"].map((a) => bpm.getAttribute(a));
  assertEquals(
    [ids, attrs, root.all("span")[0]!.getAttribute("data-col")],
    [["title", "bpm", "key", "energy"], ["separator", "vertical", "Resize BPM column", "0", "64", "48", "800", null], "handle"],
  );
});

Deno.test("a divider's pointer and keys give data: a press of the main button captures, Left and Right step 8 px, Enter resets, other keys stay the browser's", () => {
  const { doc, acts, rz } = drawn(measured());
  const key = rz("key");
  key.pointer("pointerdown", { pointerId: 4, clientX: 300, button: 2 });
  key.pointer("pointerdown", { pointerId: 4, clientX: 300 });
  key.focus();
  const left = doc.press("ArrowLeft");
  doc.press("ArrowRight");
  doc.press("Enter");
  const tab = doc.press("Tab");
  assertEquals([acts, key.captured, left.defaultPrevented, tab.defaultPrevented], [[
    { type: "col-resize-began", id: "key", pointerId: 4, x: 300 },
    { type: "col-stepped", id: "key", by: -8 },
    { type: "col-stepped", id: "key", by: 8 },
    { type: "col-reset", id: "key" },
  ], 4, true, false]);
  // No double-click reset (Joakim's decision, #274 S2): nothing listens for one.
  assertEquals(key.listeners.some((l) => l.type === "dblclick"), false);
});

Deno.test("each header cell tells its width as it is drawn, and a resize's moves come only from its own pointer", () => {
  const c = after(measured(), { type: "col-resize-began", id: "bpm", pointerId: 4, x: 100 }).cols;
  const { doc, root, acts, rz } = drawn(c, false);
  const th = root.all("div").find((e) => e.getAttribute("data-col") === "bpm" && e.getAttribute("class") === "th")!;
  doc.resize(th, { width: 70, height: 32 });
  rz("bpm").pointer("pointermove", { pointerId: 9, clientX: 140 });
  rz("bpm").pointer("pointermove", { pointerId: 4, clientX: 120 });
  rz("bpm").pointer("pointerup", { pointerId: 4, clientX: 120 });
  assertEquals([acts.filter((a) => a.type !== "col-measured" || a.id === "bpm"), root.all("span").length], [[
    { type: "col-measured", id: "bpm", px: 70 },
    { type: "col-resize-moved", pointerId: 4, x: 120 },
    { type: "col-resize-ended", pointerId: 4 },
  ], 7]); // a label per column, and no handle's cell
});

Deno.test("a sorted list's header sorts by its columns' labels: a button saying how it sorts now, as the DOM header's did; a click gives the sort", () => {
  const library = columnsFor("library");
  const { root, acts } = drawn(emptyCols({}), false, { by: "title", dir: "asc" }, library);
  const buttons = root.all("button").map((b) => [b.parent!.getAttribute("data-col"), b.getAttribute("data-sort"), b.getAttribute("aria-label"), b.text]);
  assertEquals(buttons, [
    ["title", "ascending", "Title / Artist, sorted ascending", "Title / Artist"],
    ["bpm", "none", "BPM", "BPM"],
    ["energy", "none", "Energy", "Energy"],
    ["added", "none", "Added", "Added"],
  ]);
  root.all("button")[1]!.click();
  const down = drawn(emptyCols({}), false, { by: "added", dir: "desc" }, library).root.all("button").find((b) => b.getAttribute("data-sort") !== "none")!;
  assertEquals([acts.filter((a) => a.type === "col-sort"), down.getAttribute("aria-label")], [[{ type: "col-sort", by: "bpm" }], "Added, sorted descending"]);
  // A list in its own order has labels alone, even over the columns that sort.
  assertEquals(drawn(emptyCols({}), false, null, library).root.all("button").length, 0);
});

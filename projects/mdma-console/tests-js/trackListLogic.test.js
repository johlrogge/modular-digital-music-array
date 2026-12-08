// The pure side of the unified track list: columns, presets, widths, drop position.
import {
  COLUMNS,
  PRESETS,
  columnsFor,
  gridTemplate,
  visibleColumns,
  resize,
  resetWidth,
  parseWidths,
  serializeWidths,
  widthsKey,
  ariaSort,
  dropIndex,
  reorderAllowed,
  COMPACT_PX,
  MAX_PX,
  isCompact,
  moveTargets,
  dropEdge,
  stepTarget,
  techLine,
} from "../static/js/trackListLogic.js";
import { reorder } from "../static/js/logic.js";

function eq(actual, expected) {
  const [a, e] = [JSON.stringify(actual), JSON.stringify(expected)];
  if (a !== e) throw new Error("expected " + e + ", got " + a);
}

const ids = (cols) => cols.map((c) => c.id);

Deno.test("presets: the columns of each list", () => {
  eq(ids(columnsFor("library")), ["art", "title", "album", "bpm", "key", "energy", "added", "duration", "actions"]);
  eq(ids(columnsFor("queue")), ["art", "title", "bpm", "key", "energy", "duration", "actions"]);
  eq(ids(columnsFor("playlist")), ["num", "title", "album", "bpm", "key", "energy", "duration", "actions"]);
  eq(ids(columnsFor("wb-pl")), ids(columnsFor("playlist")));
  eq(ids(columnsFor("album")), ["num", "title", "bpm", "key", "energy", "duration", "actions"]);
  eq(ids(columnsFor("artist")), ids(columnsFor("library")));
  eq(ids(columnsFor("marked")), ids(columnsFor("library")));
  eq(ids(columnsFor("wb-lib")), ["art", "title", "album", "bpm", "key", "energy", "duration", "actions"]);
  eq(ids(columnsFor("nonsense")), ids(columnsFor("library")));
  eq(Object.keys(PRESETS).sort(), ["album", "artist", "library", "marked", "playlist", "queue", "wb-lib", "wb-pl"]);
});

Deno.test("every column has what the grid and header need", () => {
  for (const c of Object.values(COLUMNS)) {
    if (!(c.minPx > 0)) throw new Error(c.id + " has no minPx");
    if (!(c.defaultPx > 0 || c.flex > 0)) throw new Error(c.id + " has neither defaultPx nor flex");
    if (typeof c.text !== "function") throw new Error(c.id + " has no text()");
  }
});

Deno.test("text: what each cell shows", () => {
  const fmt = { title: () => "T", bpm: () => "120", key: () => "8A", dur: (s) => s + "s" };
  const t = { album: "Alb", energy: 7, added: "2026-01-02T03:04", duration_secs: 61 };
  eq(COLUMNS.album.text(t, fmt), "Alb");
  eq(COLUMNS.bpm.text(t, fmt), "120");
  eq(COLUMNS.key.text(t, fmt), "8A");
  eq(COLUMNS.energy.text(t, fmt), "7");
  eq(COLUMNS.energy.text({}, fmt), "");
  eq(COLUMNS.added.text(t, fmt), "2026-01-02");
  eq(COLUMNS.duration.text(t, fmt), "61s");
  eq(COLUMNS.duration.text({}, fmt), "");
});

Deno.test("gridTemplate: fixed columns in px, flex ones as fr, stored widths win", () => {
  const cols = columnsFor("queue");
  const g = gridTemplate(cols, {});
  eq(g, "44px minmax(160px,2.2fr) 64px 72px 72px 56px 236px");
  // A resized flex column keeps its share, with the stored width as its floor, so rows still fill.
  eq(gridTemplate(cols, { title: 321 }), "44px minmax(321px,2.2fr) 64px 72px 72px 56px 236px");
  eq(gridTemplate(cols, { bpm: 90 }), "44px minmax(160px,2.2fr) 90px 72px 72px 56px 236px");
});

Deno.test("gridTemplate: a handle column goes first when asked", () => {
  const g = gridTemplate(columnsFor("queue"), {}, { handle: true });
  if (!g.startsWith("28px 44px")) throw new Error(g);
});

Deno.test("gridTemplate: icon actions are narrower", () => {
  const wide = gridTemplate(columnsFor("library"), {});
  const icons = gridTemplate(columnsFor("library"), {}, { icons: true });
  if (wide === icons) throw new Error("same");
  if (!wide.endsWith("236px")) throw new Error(wide);
});

Deno.test("visibleColumns: everything when wide, the always-shown ones never go", () => {
  const cols = columnsFor("library");
  eq(ids(visibleColumns(cols, 2000, {})), ids(cols));
  const narrow = ids(visibleColumns(cols, COMPACT_PX, {}));
  for (const keep of ["art", "title", "bpm", "key", "duration", "actions"]) if (!narrow.includes(keep)) throw new Error(keep + " dropped");
  eq(narrow.includes("added"), false);
});

Deno.test("visibleColumns: the handle column and icon actions count", () => {
  const cols = columnsFor("library");
  // Find a width where everything fits without a handle but not with one.
  let px = 2000;
  while (visibleColumns(cols, px - 1, {}).length === cols.length) px--;
  eq(visibleColumns(cols, px, {}).length, cols.length);
  if (visibleColumns(cols, px, {}, { handle: true }).length >= cols.length) throw new Error("the handle takes room");
  if (visibleColumns(cols, px, {}, { icons: true }).length < cols.length) throw new Error("icon actions give room back");
});

Deno.test("the width ceiling: stored and dragged widths never pass MAX_PX", () => {
  eq(parseWidths('{"title":99999}'), { title: MAX_PX });
  if (!gridTemplate(columnsFor("queue"), { bpm: 99999 }).includes(" " + MAX_PX + "px ")) throw new Error("not clamped");
  eq(MAX_PX, 800);
});

Deno.test("isCompact: narrower than COMPACT_PX, but unknown (0) is not", () => {
  eq(isCompact(COMPACT_PX - 1), true);
  eq(isCompact(COMPACT_PX), false);
  eq(isCompact(0), false);
});

Deno.test("moveTargets: a reorder goes by the rows' own index, so a track queued twice moves the right one", () => {
  const rows = [{ hash: "a", at: 0 }, { hash: "b", at: 1 }, { hash: "a", at: 2 }];
  eq(moveTargets(rows, 2, 0), [2, 0]);
  eq(moveTargets(rows, 0, 2), [0, 2]);
  eq(moveTargets([{ hash: "x" }, { hash: "y" }], 1, 0), [1, 0]); // no `at`: the place itself
});

Deno.test("dropEdge: which edge of the target row the drop line sits on", () => {
  eq(dropEdge(1, 3), "bottom");
  eq(dropEdge(3, 1), "top");
  eq(dropEdge(2, 2), null);
});

Deno.test("stepTarget: Alt+Up/Down by one, never out of the list", () => {
  eq(stepTarget(2, -1, 5), 1);
  eq(stepTarget(2, 1, 5), 3);
  eq(stepTarget(0, -1, 5), null);
  eq(stepTarget(4, 1, 5), null);
});

Deno.test("techLine: bpm, key and energy for the compact row", () => {
  const f = { bpm: () => "120", key: () => "8A" };
  eq(techLine({ energy: 7 }, f), "120 · 8A · E7");
  eq(techLine({}, { bpm: () => "", key: () => "" }), "");
});

Deno.test("visibleColumns: dropping order", () => {
  const cols = columnsFor("library");
  const order = [];
  let prev = ids(cols);
  for (let px = 2000; px >= 300; px -= 5) {
    const now = ids(visibleColumns(cols, px, {}));
    for (const id of prev) if (!now.includes(id)) order.push(id);
    prev = now;
  }
  eq(order, ["added", "energy", "album"]);
});

Deno.test("visibleColumns: wide stored widths drop columns sooner", () => {
  const cols = columnsFor("library");
  const base = ids(visibleColumns(cols, 1100, {}));
  const wide = ids(visibleColumns(cols, 1100, { title: 500, album: 400 }));
  if (wide.length >= base.length) throw new Error("expected fewer columns");
});

Deno.test("resize: clamped to the column's min and a ceiling, input untouched", () => {
  const w = {};
  eq(resize(w, "title", 300), { title: 300 });
  eq(w, {});
  eq(resize({}, "bpm", 1), { bpm: COLUMNS.bpm.minPx });
  eq(resize({}, "bpm", 99999).bpm <= 800, true);
  eq(resize({ a: 1 }, "bpm", 90.4), { a: 1, bpm: 90 });
  eq(resize({}, "nope", 100), {});
});

Deno.test("resetWidth: forgets one column", () => {
  eq(resetWidth({ title: 300, bpm: 80 }, "title"), { bpm: 80 });
  eq(resetWidth({}, "title"), {});
});

Deno.test("parseWidths is tolerant, serializeWidths round-trips", () => {
  eq(parseWidths(null), {});
  eq(parseWidths(""), {});
  eq(parseWidths("{nope"), {});
  eq(parseWidths("[1,2]"), {});
  eq(parseWidths('"x"'), {});
  eq(parseWidths('{"title":300,"bpm":"wide","key":-5,"energy":null,"album":NaN}'), {});
  eq(parseWidths('{"title":300.4,"bpm":"wide"}'), { title: 300 });
  eq(parseWidths(serializeWidths({ title: 300, bpm: 80 })), { title: 300, bpm: 80 });
});

Deno.test("widthsKey: one per list", () => {
  if (widthsKey("queue") === widthsKey("library")) throw new Error("same key");
  eq(typeof widthsKey("queue"), "string");
});

Deno.test("ariaSort", () => {
  eq(ariaSort("bpm", { by: "bpm", dir: "asc" }), "ascending");
  eq(ariaSort("bpm", { by: "bpm", dir: "desc" }), "descending");
  eq(ariaSort("bpm", { by: "title", dir: "asc" }), "none");
});

Deno.test("dropIndex agrees with logic.reorder's splice semantics", () => {
  const mids = [10, 30, 50, 70]; // four rows 20px high
  const items = ["a", "b", "c", "d"];
  eq(dropIndex(0, mids, 2), 0);
  eq(dropIndex(5, mids, 0), 0); // above itself: no change
  eq(dropIndex(15, mids, 0), 0); // just under itself: no change
  eq(dropIndex(35, mids, 0), 1);
  eq(dropIndex(55, mids, 0), 2);
  eq(dropIndex(100, mids, 0), 3);
  eq(dropIndex(100, mids, 3), 3);
  eq(dropIndex(20, mids, 3), 1);
  eq(reorder(items, 0, dropIndex(100, mids, 0)), ["b", "c", "d", "a"]);
  eq(reorder(items, 3, dropIndex(0, mids, 3)), ["d", "a", "b", "c"]);
  eq(reorder(items, 1, dropIndex(60, mids, 1)), ["a", "c", "b", "d"]);
});

Deno.test("dropIndex: no rows, no change", () => {
  eq(dropIndex(10, [], 0), 0);
});

Deno.test("reorderAllowed: only for 2+ rows, never while filtered", () => {
  eq(reorderAllowed({ count: 3, filtered: false }), true);
  eq(reorderAllowed({ count: 3, filtered: true }), false);
  eq(reorderAllowed({ count: 1, filtered: false }), false);
});

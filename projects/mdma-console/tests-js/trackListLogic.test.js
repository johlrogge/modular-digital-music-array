// The pure side of the unified track list: columns, presets, widths, drop position.
import {
  COLUMNS,
  PRESETS,
  columnsFor,
  gridTemplate,
  visibleColumns,
  actionsPxFor,
  tradeWidths,
  tradePartner,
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
  rowPx,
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
  eq(ids(columnsFor("history")), ids(columnsFor("queue"))); // Recently played has Up next's columns
  eq(Object.keys(PRESETS).sort(), ["album", "artist", "history", "library", "marked", "playlist", "queue", "wb-lib", "wb-pl"]);
});

Deno.test("every column has what the grid and header need", () => {
  for (const c of Object.values(COLUMNS)) {
    if (c.id === "actions") continue; // its width is actionsPxFor's alone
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

Deno.test("gridTemplate: title is the one flexible track, the others exact px, actions fixed", () => {
  const cols = columnsFor("queue");
  eq(gridTemplate(cols, {}), "44px minmax(160px,1fr) 64px 72px 72px 56px 82px");
  eq(gridTemplate(cols, { bpm: 90 }), "44px minmax(160px,1fr) 90px 72px 72px 56px 82px");
  // The title's width is whatever is left: a stored one is not read.
  eq(gridTemplate(cols, { title: 321 }), "44px minmax(160px,1fr) 64px 72px 72px 56px 82px");
});

Deno.test("gridTemplate: for every preset only title is fr, actions has no fr", () => {
  for (const id of Object.keys(PRESETS)) {
    const cols = columnsFor(id);
    const g = gridTemplate(cols, {});
    eq(g.split(" ").filter((p) => p.includes("fr")).length, 1);
    eq(g.includes("minmax(160px,1fr)"), true);
    eq(g.endsWith("px") && !g.endsWith("fr)"), true);
  }
});

Deno.test("tradePartner: the next shown column, unless it is fixed (art, num, actions) or there is none", () => {
  const cols = columnsFor("library");
  eq(tradePartner(cols, "title"), "album");
  eq(tradePartner(cols, "album"), "bpm");
  eq(tradePartner(cols, "duration"), null); // actions follows: it never gives or takes room
  eq(tradePartner(visibleColumns(cols, 700, {}), "title"), "bpm"); // album is not shown
  eq(tradePartner(cols, "nope"), null);
});

Deno.test("tradeWidths: the divider gives the left column +dx and the right one -dx", () => {
  eq(tradeWidths({}, "bpm", 64, "key", 72, 10), { bpm: 74, key: 62 });
  eq(tradeWidths({ album: 150 }, "bpm", 64, "key", 72, -8), { album: 150, bpm: 56, key: 80 });
  eq(tradeWidths({}, "bpm", 64, "key", 72, 3.4), { bpm: 67, key: 69 });
});

Deno.test("tradeWidths: title is flexible, so only its neighbour is stored and the title gives or takes the room", () => {
  // Title left of the divider: rendered width 400, album 140. Dragging right shrinks the album.
  eq(tradeWidths({}, "title", 400, "album", 140, 20), { album: 120 });
  eq(tradeWidths({}, "title", 400, "album", 140, -30), { album: 170 });
  // Title is never on the right: it follows art or num, which have no divider to drag.
  for (const id of Object.keys(PRESETS)) {
    const cols = PRESETS[id];
    eq(["art", "num"].includes(cols[cols.indexOf("title") - 1]), true);
  }
});

Deno.test("tradeWidths: the divider stops when either side reaches its minimum", () => {
  // The left one cannot go below its minimum ...
  eq(tradeWidths({}, "bpm", 64, "key", 72, -500), { bpm: COLUMNS.bpm.minPx, key: 72 + (64 - COLUMNS.bpm.minPx) });
  // ... nor the right one.
  eq(tradeWidths({}, "bpm", 64, "key", 72, 500), { bpm: 64 + (72 - COLUMNS.key.minPx), key: COLUMNS.key.minPx });
  // Title 10px above its minimum: the divider can only go 10px left, so album takes 10px.
  eq(tradeWidths({}, "title", COLUMNS.title.minPx + 10, "album", 140, -500), { album: 150 });
  // The right neighbour 10px above its minimum: title can only grow by 10px.
  eq(tradeWidths({}, "title", 400, "album", COLUMNS.album.minPx + 10, 500), { album: COLUMNS.album.minPx });
  // MAX_PX caps the one that grows.
  eq(tradeWidths({}, "album", 790, "bpm", 300, 500), { album: MAX_PX, bpm: 300 - (MAX_PX - 790) });
});

Deno.test("widths are kept under a new key: those saved by the old flex-floor model are never read", () => {
  eq(widthsKey("queue"), "mdma.tracklist.widths.v2.queue");
});

Deno.test("gridTemplate: a handle column goes first when asked", () => {
  const g = gridTemplate(columnsFor("queue"), {}, { handle: true });
  if (!g.startsWith("28px 44px")) throw new Error(g);
});

Deno.test("gridTemplate: actions holds only the always-shown buttons (the quick ones overlay), so it is narrow", () => {
  eq(gridTemplate(columnsFor("library"), {}).endsWith(" 82px"), true);
  eq(gridTemplate(columnsFor("wb-lib"), {}, { actionsPx: actionsPxFor(true) }).endsWith(" 124px"), true);
});

Deno.test("actionsPxFor: the heart and more, plus one when the rows add an end button", () => {
  // 40px buttons with a 2px gap. The preview button overlays the title (.qas) and reserves nothing.
  eq(actionsPxFor(false), 82);
  eq(actionsPxFor(true), 124);
  eq(actionsPxFor(undefined), 82);
});

Deno.test("visibleColumns: the narrow actions column fits the library preset from 894 px", () => {
  const cols = columnsFor("library");
  // The whole library preset needs 894 px (columns 782, gaps 96, padding 16) with 82px actions.
  eq(visibleColumns(cols, 894, {}).length, cols.length);
  eq(visibleColumns(cols, 893, {}).length, cols.length - 1);
});

Deno.test("visibleColumns: everything when wide, the always-shown ones never go", () => {
  const cols = columnsFor("library");
  eq(ids(visibleColumns(cols, 2000, {})), ids(cols));
  const narrow = ids(visibleColumns(cols, COMPACT_PX, {}));
  for (const keep of ["art", "title", "bpm", "key", "duration", "actions"]) if (!narrow.includes(keep)) throw new Error(keep + " dropped");
  eq(narrow.includes("added"), false);
});

Deno.test("visibleColumns: the handle column and the actions width count", () => {
  const cols = columnsFor("library");
  // Find a width where everything fits without a handle but not with one.
  let px = 2000;
  while (visibleColumns(cols, px - 1, {}).length === cols.length) px--;
  eq(visibleColumns(cols, px, {}).length, cols.length);
  if (visibleColumns(cols, px, {}, { handle: true }).length >= cols.length) throw new Error("the handle takes room");
  if (visibleColumns(cols, px, {}, { actionsPx: 124 }).length >= cols.length) throw new Error("wider actions take room");
  eq(visibleColumns(cols, px - 40, {}, { actionsPx: 42 }).length, cols.length);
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

Deno.test("stepTarget: Alt+Up/Down by one, never above the first row nor below the last", () => {
  const mid = { at: 2, last: false };
  eq(stepTarget(mid, -1), 1);
  eq(stepTarget(mid, 1), 3);
  eq(stepTarget({ at: 0, last: false }, -1), null);
  eq(stepTarget({ at: 4, last: true }, 1), null);
  eq(stepTarget({ at: 4, last: true }, -1), 3);
  // The only row is first and last: it moves nowhere.
  eq(stepTarget({ at: 0, last: true }, -1), null);
  eq(stepTarget({ at: 0, last: true }, 1), null);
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

Deno.test("rowPx: one row height per layout, 60px wide and two lines compact, taller with a larger root font, never under 60px", () => {
  eq([rowPx(false, 16), rowPx(true, 16)], [60, 81]);
  eq([rowPx(false, 24), rowPx(true, 24), rowPx(false, 10), rowPx(true, 10)], [80, 116, 60, 60]);
});

// The playlist insertion cursor (ADR-062 section 2): selection to gap, the narrowed mapping, advance after an
// insert, clamping after a new snapshot, undo and redo, and the neighbours. No page, no network, no timers.
import { followFocus, markerFor, escapeCursor, endCursor, cursorAfter, cursorBefore, gapOf, clampCursor, stepCursor, advance, insertedVisible, travelHistory, neighbours, insertOps, cursorStatus } from "../static/js/cursorLogic.js";

function eq(actual, expected) {
  const [a, e] = [JSON.stringify(actual), JSON.stringify(expected)];
  if (a !== e) throw new Error("expected " + e + ", got " + a);
}

const rowsAt = (...ats) => ats.map((at) => ({ at }));

Deno.test("nothing selected: the gap is the end, and an empty playlist has gap 0", () => {
  eq(gapOf(endCursor(), 40), 40);
  eq(gapOf(endCursor(), 0), 0);
});

Deno.test("a selected track puts the cursor after it", () => {
  eq(gapOf(cursorAfter(11), 40), 12);
  eq(gapOf(cursorAfter(39), 40), 40);
});

Deno.test("before the first track is gap 0, with nothing selected", () => {
  eq(cursorBefore(0), { gap: 0, selected: null });
  eq(gapOf(cursorBefore(0), 40), 0);
});

Deno.test("up from the first track goes before it; down from there selects it again", () => {
  const visible = rowsAt(0, 1, 2);
  eq(stepCursor(cursorAfter(0), -1, visible, 0), cursorBefore(0));
  eq(stepCursor(cursorBefore(0), 1, visible, 0), cursorAfter(0));
});

Deno.test("up from the first track when already before it, and any step from another row, leave it to the focus", () => {
  const visible = rowsAt(0, 1, 2);
  eq(stepCursor(cursorBefore(0), -1, visible, 0), null);
  eq(stepCursor(cursorAfter(1), -1, visible, 1), null);
  eq(stepCursor(cursorAfter(1), 1, visible, 1), null);
  eq(stepCursor(cursorAfter(0), 1, visible, 0), null);
});

Deno.test("narrowed: a visible row with full index j puts the cursor at j+1", () => {
  eq(gapOf(cursorAfter(rowsAt(3, 7, 9)[1].at), 12), 8);
});

Deno.test("narrowed: up from the first visible row puts the cursor at its full index", () => {
  const visible = rowsAt(3, 7, 9);
  eq(stepCursor(cursorAfter(3), -1, visible, 3), cursorBefore(3));
  eq(gapOf(cursorBefore(3), 12), 3);
  eq(stepCursor(cursorBefore(3), 1, visible, 3), cursorAfter(3));
});

Deno.test("narrowed: the first visible row is the first of the visible rows, not of the playlist", () => {
  eq(stepCursor(cursorAfter(7), -1, rowsAt(3, 7, 9), 7), null);
});

Deno.test("insert ops carry the gap", () => {
  eq(insertOps(3, ["h"], "Skip"), [{ op: "Insert", at: 3, hashes: ["h"], duplicates: "Skip" }]);
  eq(insertOps(0, ["a", "b"], "Keep"), [{ op: "Insert", at: 0, hashes: ["a", "b"], duplicates: "Keep" }]);
});

Deno.test("advance moves past what was inserted and selects the last inserted entry", () => {
  eq(advance(cursorAfter(4), 5, 10, 12), cursorAfter(6));
  eq(advance(endCursor(), 10, 10, 11), cursorAfter(10));
  eq(advance(cursorBefore(0), 0, 10, 13), cursorAfter(2));
});

Deno.test("advance counts only what was inserted: skipped duplicates do not move it", () => {
  eq(advance(cursorAfter(4), 5, 10, 10), cursorAfter(4));
  eq(advance(endCursor(), 10, 10, 10), endCursor());
});

Deno.test("chained adds build a set in order", () => {
  let cursor = cursorAfter(1);
  let len = 5;
  for (let i = 0; i < 3; i++) {
    const gap = gapOf(cursor, len);
    cursor = advance(cursor, gap, len, len + 1);
    len += 1;
  }
  eq(cursor, cursorAfter(4));
});

Deno.test("an insert hidden by the narrowing is told apart from a visible one", () => {
  eq(insertedVisible(rowsAt(0, 1, 9), 5, 2), false);
  eq(insertedVisible(rowsAt(0, 5, 9), 5, 2), true);
  eq(insertedVisible(rowsAt(0, 6, 9), 5, 2), true);
  eq(insertedVisible(rowsAt(0, 7, 9), 5, 2), false);
  eq(insertedVisible([], 0, 1), false);
});

Deno.test("clamping after a new snapshot keeps the selection by index", () => {
  eq(clampCursor(cursorAfter(4), 10), cursorAfter(4));
  eq(clampCursor(cursorAfter(9), 5), cursorAfter(4));
  eq(clampCursor(cursorBefore(7), 5), { gap: 5, selected: null });
  eq(clampCursor(cursorBefore(0), 5), cursorBefore(0));
});

Deno.test("clamping: the end stays the end, and an empty playlist has the end cursor", () => {
  eq(clampCursor(endCursor(), 12), endCursor());
  eq(clampCursor(cursorAfter(3), 0), endCursor());
});

Deno.test("neighbours are the full-playlist entries at gap-1 and gap", () => {
  const entries = ["a", "b", "c"];
  eq(neighbours(1, entries), { before: "a", after: "b" });
  eq(neighbours(0, entries), { before: null, after: "a" });
  eq(neighbours(3, entries), { before: "c", after: null });
  eq(neighbours(0, []), { before: null, after: null });
});

Deno.test("undo restores the cursor saved with the entry; redo the one after it", () => {
  const undo = [{ previous: "file0", cursor: cursorAfter(2) }];
  const redo = [];
  // The edit moved the cursor to after entry 4; Undo takes the playlist back and the cursor with it.
  const restored = travelHistory(undo, redo, cursorAfter(4), "file1");
  eq(restored, cursorAfter(2));
  eq(undo, []);
  eq(redo, [{ previous: "file1", cursor: cursorAfter(4) }]);
  // Redo goes the other way and gets the cursor the edit had left.
  const again = travelHistory(redo, undo, cursorAfter(2), "file0");
  eq(again, cursorAfter(4));
  eq(redo, []);
  eq(undo, [{ previous: "file0", cursor: cursorAfter(2) }]);
});

Deno.test("a revert that wrote nothing leaves no entry on the other stack", () => {
  const undo = [{ previous: "f", cursor: endCursor() }];
  const redo = [];
  travelHistory(undo, redo, endCursor(), null);
  eq(redo, []);
});

Deno.test("add, undo, redo: redo gets the cursor the add left, not the one clamped by the shorter snapshot", () => {
  const undo = [];
  const redo = [];
  // Append at the end of 5 entries: the entry saves the cursor from before the add.
  let cursor = endCursor();
  const afterAdd = advance(cursor, 5, 5, 6);
  undo.push({ previous: "file0", cursor });
  cursor = afterAdd;
  // Undo: the cursor in hand when it started goes to the redo entry, even though the reverted snapshot clamps the live one.
  const current = cursor;
  const clamped = clampCursor(cursor, 5);
  eq(clamped, cursorAfter(4));
  cursor = clampCursor(travelHistory(undo, redo, current, "file1"), 5);
  eq(cursor, endCursor());
  eq(redo, [{ previous: "file1", cursor: cursorAfter(5) }]);
  // Redo restores it against the longer snapshot.
  cursor = clampCursor(travelHistory(redo, undo, cursor, "file0"), 6);
  eq(cursor, cursorAfter(5));
});

Deno.test("followFocus: focus returning to the row the cursor is before keeps it before; any other focus selects that row", () => {
  eq(followFocus(cursorBefore(0), 0), cursorBefore(0));
  eq(followFocus(cursorBefore(3), 3), cursorBefore(3));
  eq(followFocus(cursorBefore(3), 4), cursorAfter(4));
  eq(followFocus(cursorAfter(3), 3), cursorAfter(3));
  eq(followFocus(endCursor(), 2), cursorAfter(2));
});

Deno.test("markerFor: a line above the first drawn row at or after the gap, below the last only when it is the last visible row", () => {
  eq(markerFor(0, [0, 1, 2], 2), { at: 0, side: "before" });
  eq(markerFor(2, [0, 1, 2], 2), { at: 2, side: "before" });
  eq(markerFor(3, [0, 1, 2], 2), { at: 2, side: "after" });
  eq(markerFor(5, [3, 7, 9], 9), { at: 7, side: "before" });
  // Paged: 60 drawn of 100, the gap at the end is not drawn yet: no marker.
  const drawn = Array.from({ length: 60 }, (_, i) => i);
  eq(markerFor(100, drawn, 99), null);
  eq(markerFor(60, drawn, 99), null);
  eq(markerFor(100, [], 99), null);
});

Deno.test("Escape leaves the selection: the cursor returns to the end", () => {
  eq(gapOf(escapeCursor(cursorAfter(3)), 40), 40);
  eq(escapeCursor(cursorBefore(0)), endCursor());
});

const title = (e) => e;

Deno.test("the status line says where an add goes", () => {
  const entries = ["One", "Two", "Three"];
  eq(cursorStatus(endCursor(), entries, title), "Adding at the end");
  eq(cursorStatus(endCursor(), [], title), "Adding at the end");
  eq(cursorStatus(cursorBefore(0), entries, title), "Adding before the first track");
  eq(cursorStatus(cursorAfter(1), entries, title), "Adding after “Two” (2 of 3)");
  eq(cursorStatus(cursorAfter(2), entries, title), "Adding after “Three” (3 of 3)");
});

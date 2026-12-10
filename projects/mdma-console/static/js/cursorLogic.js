// The playlist insertion cursor (ADR-062 section 2), as pure rules (ADR-040 section 4). No page, no
// network, no timers; workbench.js draws and sends.
//
// The cursor is a gap `0..=len` in the playlist's entries: gap i is "after entry i-1, before entry i".
// It follows the selection, so it is kept as { gap, selected }:
//   - a selected entry j: { gap: j + 1, selected: j }  (the cursor is after it);
//   - before entry j, nothing selected: { gap: j, selected: null }  (gap 0 is "before the first track");
//   - nothing selected: { gap: null, selected: null }  (the end: it follows the playlist's length).
// Indexes are positions in the *full* playlist (a row's `at`), never among the rows a narrowing shows.

/**
 * @typedef {{ gap: number | null, selected: number | null }} Cursor
 */

/** The cursor of a playlist nobody has selected in: at the end, so adding appends. @returns {Cursor} */
export const endCursor = () => ({ gap: null, selected: null });

/** The cursor after entry `index`, which is selected. @param {number} index @returns {Cursor} */
export const cursorAfter = (index) => ({ gap: index + 1, selected: index });

/** The cursor before entry `index`, with nothing selected. @param {number} index @returns {Cursor} */
export const cursorBefore = (index) => ({ gap: index, selected: null });

const within = (n, len) => Math.max(0, Math.min(len, n));

/** The gap of `cursor` in a playlist of `len` entries: always `0..=len`. @param {Cursor} cursor @param {number} len */
export const gapOf = (cursor, len) => (cursor.gap === null ? len : within(cursor.gap, len));

/**
 * `cursor` made valid for a playlist of `len` entries (after a 409, a reload or a revert): the
 * selection is kept by index, clamped, never re-found by hash (a hash may be in the playlist twice).
 * @param {Cursor} cursor
 * @param {number} len
 * @returns {Cursor}
 */
export function clampCursor(cursor, len) {
  if (len === 0) return endCursor();
  if (cursor.selected !== null) return cursorAfter(within(cursor.selected, len - 1));
  return cursor.gap === null ? cursor : { gap: within(cursor.gap, len), selected: null };
}

/**
 * The cursor when the focus lands on the row at full index `at`: after it, except that the focus
 * coming back to the row the cursor is before (a redraw refocuses it) keeps the cursor before it.
 * @param {Cursor} cursor
 * @param {number} at
 * @returns {Cursor}
 */
export const followFocus = (cursor, at) => (cursor.selected === null && cursor.gap === at ? cursor : cursorAfter(at));

/** Escape lets go of the selection: nothing selected, so the cursor is at the end. @param {Cursor} _cursor @returns {Cursor} */
export const escapeCursor = (_cursor) => endCursor();

/**
 * Where the insertion marker goes: a line above the first drawn row at or after `gap`, else below the
 * last drawn row, but only when that is the last visible row (a paged list that has not drawn the
 * gap's neighbours has no marker rather than a wrong one). `drawnAts` are the full indexes of the
 * drawn rows in order; `lastVisibleAt` is that of the last row the pane shows.
 * @param {number} gap
 * @param {number[]} drawnAts
 * @param {number | null} lastVisibleAt
 * @returns {{ at: number, side: "before" | "after" } | null}
 */
export function markerFor(gap, drawnAts, lastVisibleAt) {
  const next = drawnAts.find((at) => at >= gap);
  if (next !== undefined) return { at: next, side: "before" };
  const last = drawnAts[drawnAts.length - 1];
  return last !== undefined && last === lastVisibleAt ? { at: last, side: "after" } : null;
}

/**
 * What a step of the row keys does to the cursor, for the row at full index `at` that has the focus:
 * up from the first visible row goes before it, and down from there selects it again. Any other step
 * moves the focus, and the focus moves the cursor, so it is null here. `visible` are the rows shown
 * (each with its full index `at`); in a narrowed pane "first" is the first of those.
 * @param {Cursor} cursor
 * @param {number} dir -1 up, 1 down
 * @param {{ at: number }[]} visible
 * @param {number} at
 * @returns {Cursor | null}
 */
export function stepCursor(cursor, dir, visible, at) {
  if (!visible.length || visible[0].at !== at) return null;
  const before = cursor.selected === null && cursor.gap === at;
  if (dir < 0) return before ? null : cursorBefore(at);
  return before ? cursorAfter(at) : null;
}

/**
 * The ops that insert `hashes` at `gap`.
 * @param {number} gap
 * @param {string[]} hashes
 * @param {string} duplicates "Skip" or "Keep"
 */
export const insertOps = (gap, hashes, duplicates) => [{ op: "Insert", at: gap, hashes, duplicates }];

/**
 * The cursor after an insert sent at `gap`: past what was inserted, with the last inserted entry
 * selected. `lenBefore` and `lenAfter` are the playlist's lengths before and in the Applied
 * snapshot, so skipped duplicates count for nothing and an insert that wrote nothing moves nothing.
 * @param {Cursor} cursor the cursor before the insert
 * @param {number} gap
 * @param {number} lenBefore
 * @param {number} lenAfter
 * @returns {Cursor}
 */
export function advance(cursor, gap, lenBefore, lenAfter) {
  const added = lenAfter - lenBefore;
  return added > 0 ? cursorAfter(gap + added - 1) : cursor;
}

/**
 * Whether any of the `count` entries inserted at `at` is among the rows a narrowing shows
 * (`visible` are drawn after the insert, each with its full index).
 * @param {{ at: number }[]} visible
 * @param {number} at
 * @param {number} count
 */
export const insertedVisible = (visible, at, count) => visible.some((r) => r.at >= at && r.at < at + count);

/**
 * Undo or Redo: take the newest of `from` ({ previous, cursor } entries) and put what the revert
 * replaced (`previous`, null when it wrote nothing) on `to`, with `current`, the cursor now. Returns the
 * cursor saved with the entry taken: Undo gets the one from before the edit, Redo the one after it.
 * @template P
 * @param {{ previous: P, cursor: Cursor }[]} from
 * @param {{ previous: P, cursor: Cursor }[]} to
 * @param {Cursor} current
 * @param {P | null | undefined} previous
 * @returns {Cursor}
 */
export function travelHistory(from, to, current, previous) {
  const entry = /** @type {{ previous: P, cursor: Cursor }} */ (from.pop());
  if (previous != null) to.push({ previous, cursor: current });
  return entry.cursor;
}

/**
 * The entries either side of `gap` in the full playlist: what a relative filter reads (ADR-062 section 3).
 * @template E
 * @param {number} gap
 * @param {E[]} entries
 * @returns {{ before: E | null, after: E | null }}
 */
export const neighbours = (gap, entries) => ({ before: gap > 0 ? (entries[gap - 1] ?? null) : null, after: entries[gap] ?? null });

/**
 * The status line of the playlist pane: where an add goes. `titleOf(entry)` words an entry.
 * @template E
 * @param {Cursor} cursor
 * @param {E[]} entries
 * @param {(entry: E) => string} titleOf
 */
export function cursorStatus(cursor, entries, titleOf) {
  const len = entries.length;
  const gap = gapOf(cursor, len);
  if (len === 0 || (cursor.gap === null)) return "Adding at the end";
  if (gap === 0) return "Adding before the first track";
  if (gap === len && cursor.selected === null) return "Adding at the end";
  return "Adding after “" + titleOf(entries[gap - 1]) + "” (" + gap + " of " + len + ")";
}

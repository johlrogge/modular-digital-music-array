// Copied from utsikt v0.30.0. Change it there, not here. To update, read UPDATING.md there.
// A long list drawn in part: the rows near the visible part, the kept ones, and gaps
// that hold the place of the rest. Pure, and generic in what a row is drawn as.

/** The rows a page holds, which any readonly array is. A new reference is a change. */
export interface Rows<R> {
  readonly length: number;
  slice(start: number, end: number): readonly R[];
}

/** What is visible of a list whose rows are all one height, in CSS px. */
export interface Window {
  /** The list's `scrollTop`, from its `scroll` event. */
  readonly top: number;
  /** The list's visible height, as from `watch.resized`. */
  readonly height: number;
  /** The height of every row. */
  readonly row: number;
  /** How far beyond each edge rows are drawn. */
  readonly overscan: number;
  /** Indices drawn wherever they are, such as the focused row; out of range is none. */
  readonly keep: readonly number[];
}

/**
 * The rows near the visible part and the kept ones, in index order, `row(r, index)`
 * each, and between them `gap(height, before)`, where `before` is the index of the row
 * after it, or `length` at the end. Gaps and rows add up to `length × row`. A gap never
 * crosses a row, so keyed by `before`, a kept row keeps its place among the nodes.
 */
export function windowed<R, V>(
  rows: Rows<R>,
  window: Window,
  row: (r: R, index: number) => V,
  gap: (height: number, before: number) => V,
): V[] {
  const { length } = rows;
  const most = Math.max(0, length * window.row - window.height);
  const top = Math.min(most, Math.max(0, window.top));
  const first = Math.max(0, Math.floor((top - window.overscan) / window.row));
  const last = Math.min(
    length,
    Math.ceil((top + window.height + window.overscan) / window.row),
  );
  const range = Array.from({ length: last - first }, (_, k) => first + k);
  const drawn = [...new Set([...window.keep, ...range])]
    .filter((i) => Number.isInteger(i) && i >= 0 && i < length)
    .sort((a, b) => a - b);
  const out: V[] = [];
  let at = 0;
  const fill = (to: number) => {
    if (to > at) out.push(gap((to - at) * window.row, to));
  };
  for (const i of drawn) {
    fill(i);
    out.push(row(rows.slice(i, i + 1)[0]!, i));
    at = i + 1;
  }
  fill(length);
  return out;
}

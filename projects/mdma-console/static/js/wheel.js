// @ts-check
// The one reading of a wheel or trackpad event's deltas, shared by the editor's zoomed view and pinch (editorLogic.js) and
// the overview strip (overviewStrip.ts). A leaf: no imports, no page.

/** CSS px a wheel "line" is worth (deltaMode 1). */
export const WHEEL_LINE_PX = 16;

/**
 * How far (css px) a wheel or trackpad event scrolls something `widthPx` wide: the larger axis (a diagonal swipe does not add up),
 * a line delta `WHEEL_LINE_PX` and a page delta the width.
 * @param {{ deltaX: number, deltaY: number, deltaMode: number }} wheel @param {number} widthPx
 */
export function wheelPx({ deltaX, deltaY, deltaMode }, widthPx) {
  const delta = Math.abs(deltaX) > Math.abs(deltaY) ? deltaX : deltaY;
  return delta * (deltaMode === 1 ? WHEEL_LINE_PX : deltaMode === 2 ? widthPx : 1);
}

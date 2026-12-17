// The decisions of the horizontal swipe gesture (lists.js `swipe`), pure so they can be tested
// without a touch screen. Travel is in px, `mx` along the swipe's direction (negative: the wrong
// way) and `my` vertical.

/** How far the finger must travel, either way, before the gesture is a swipe or a scroll for good. */
export const AXIS_LOCK_PX = 10;

/**
 * The axis of the gesture: `axis` when it is already locked, else null until the finger has
 * travelled AXIS_LOCK_PX, then "x" (a swipe) when it went further across than up or down, "y" (a
 * scroll) otherwise. Once locked it never changes, however the finger wanders afterwards.
 */
export function lockAxis(axis, mx, my) {
  if (axis) return axis;
  if (Math.max(Math.abs(mx), Math.abs(my)) < AXIS_LOCK_PX) return null;
  return Math.abs(mx) > Math.abs(my) ? "x" : "y";
}

/**
 * Whether letting go commits the swipe: it is locked to the horizontal, went past `threshold` the
 * right way, and its vertical travel is at most half its horizontal travel (a diagonal drag is
 * not a deliberate swipe).
 */
export function shouldCommit(axis, mx, my, threshold) {
  return axis === "x" && mx >= threshold && Math.abs(my) <= Math.abs(mx) / 2;
}

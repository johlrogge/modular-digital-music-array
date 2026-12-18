// @ts-check
// Dragging with a pointer, said once: the element captures the pointer (so touch and mouse alike keep
// the drag outside it) and the drag ends exactly once, however it ends.

/**
 * Follow the pointer of `downEvent` (a pointerdown on `el`) until it ends: `move(ev)` on each
 * pointermove, then `end(true)` on pointerup, or `end(false)` on pointercancel, on a lost capture or on
 * the returned cancel(). `end` runs once and the listeners are gone by then.
 * @param {Pick<HTMLElement, "setPointerCapture" | "addEventListener" | "removeEventListener">} el
 * @param {{ pointerId: number }} downEvent
 * @param {{ move: (ev: PointerEvent) => void, end: (commit: boolean) => void }} drag
 * @returns {() => void} cancel
 */
export function captureDrag(el, downEvent, { move, end }) {
  let over = false;
  const off = () => {
    el.removeEventListener("pointermove", /** @type {EventListener} */ (move));
    el.removeEventListener("pointerup", up);
    el.removeEventListener("pointercancel", cancel);
    el.removeEventListener("lostpointercapture", cancel);
  };
  /** @param {boolean} commit */
  const finish = (commit) => {
    if (over) return;
    over = true;
    off();
    end(commit);
  };
  const up = () => finish(true);
  const cancel = () => finish(false);
  el.setPointerCapture(downEvent.pointerId);
  el.addEventListener("pointermove", /** @type {EventListener} */ (move));
  el.addEventListener("pointerup", up);
  el.addEventListener("pointercancel", cancel);
  el.addEventListener("lostpointercapture", cancel);
  return cancel;
}

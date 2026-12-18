// captureDrag: one drag, one end, no listeners left. A fake element stands for the page's.
import { captureDrag } from "../static/js/pointer.js";

function same(actual, expected) {
  const [a, e] = [JSON.stringify(actual), JSON.stringify(expected)];
  if (a !== e) throw new Error("expected " + e + ", got " + a);
}

class El extends EventTarget {
  captured = [];
  listeners = 0;
  setPointerCapture(id) {
    this.captured.push(id);
  }
  releasePointerCapture() {}
  addEventListener(type, fn, opts) {
    this.listeners++;
    super.addEventListener(type, fn, opts);
  }
  removeEventListener(type, fn, opts) {
    this.listeners--;
    super.removeEventListener(type, fn, opts);
  }
}
const fire = (el, type, props = {}) => el.dispatchEvent(Object.assign(new Event(type), props));

function drag() {
  const el = new El();
  const log = [];
  const cancel = captureDrag(el, { pointerId: 7 }, { move: (ev) => log.push("move " + ev.clientX), end: (commit) => log.push("end " + commit) });
  return { el, log, cancel };
}

Deno.test("the element captures the pointer and moves are passed on", () => {
  const { el, log } = drag();
  same(el.captured, [7]);
  fire(el, "pointermove", { clientX: 5 });
  same(log, ["move 5"]);
});

Deno.test("pointerup ends it once, committed, and the listeners are gone", () => {
  const { el, log } = drag();
  fire(el, "pointerup");
  same(log, ["end true"]);
  same(el.listeners, 0);
  fire(el, "pointermove", { clientX: 9 });
  fire(el, "pointerup");
  fire(el, "lostpointercapture"); // what releasing the capture sends
  same(log, ["end true"]);
});

Deno.test("pointercancel, a lost capture and cancel() each end it, not committed", () => {
  for (const how of ["pointercancel", "lostpointercapture", "cancel"]) {
    const { el, log, cancel } = drag();
    if (how === "cancel") cancel();
    else fire(el, how);
    same([how, log, el.listeners], [how, ["end false"], 0]);
  }
});

Deno.test("cancel() after the end does nothing more", () => {
  const { el, log, cancel } = drag();
  fire(el, "pointerup");
  cancel();
  same(log, ["end true"]);
});

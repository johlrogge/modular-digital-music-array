// Time, frames and paints for the measure probes' page tests (measureProbe.test.ts,
// measureLibraryProbe.test.ts), on an in-memory page (fakeBrowser.ts). They move only when a test
// says (`frame`): a frame first drains the microtasks the task before it left, as a browser does at
// the end of every task, then runs the frame callbacks, then the microtasks (the mutation records),
// then the messages a paint posts, then the tasks a test put after it, then (with `timers`) the
// timeouts due by then. So a sample's time is a count of frames.
import type { Browser } from "./fakeBrowser.ts";
import { settle } from "./fakeNode.ts";

export const FRAME_MS = 10;

/**
 * Install the page's clock on `doc`: performance.now, the MessageChannel a paint posts through, and
 * with `timers` a setTimeout that runs once its time has come (fakeBrowser.ts's never runs).
 */
export function pageTime(doc: Browser, opts: { timers?: boolean } = {}) {
  // deno-lint-ignore no-explicit-any
  const g = globalThis as any;
  let now = 0;
  let frames = 0;
  Object.defineProperty(performance, "now", { configurable: true, value: () => now });
  // A paint's message (gate.ts afterPaint posts one from a frame callback): delivered by `frame`, after the frame.
  const posted: (() => void)[] = [];
  g.MessageChannel = class {
    port1 = { onmessage: null as (() => void) | null, close() {} };
    port2 = { postMessage: () => void posted.push(() => this.port1.onmessage?.()), close() {} };
  };
  const tasks = new Map<number, (() => void)[]>();
  let timeouts: { id: number; at: number; fn: () => void }[] = [];
  let lastTimeout = 0;
  if (opts.timers) {
    g.setTimeout = (fn: () => void, ms = 0) => {
      const id = ++lastTimeout;
      timeouts.push({ id, at: now + ms, fn });
      return id;
    };
    g.clearTimeout = (id: number) => void (timeouts = timeouts.filter((x) => x.id !== id));
  }
  const t = {
    now: () => now,
    frames: () => frames,
    /** Run `fn` as a task after the paint of the `k`th frame from now: a long task the frame did not wait for. */
    later: (k: number, fn: () => void) => void tasks.set(frames + k, [...(tasks.get(frames + k) ?? []), fn]),
    /** One frame (see the header). */
    async frame(): Promise<void> {
      await settle();
      frames++;
      now += FRAME_MS;
      doc.animate();
      await settle();
      for (const m of posted.splice(0)) m();
      await settle();
      for (const task of tasks.get(frames) ?? []) task();
      tasks.delete(frames);
      await settle();
      const due = timeouts.filter((x) => x.at <= now);
      timeouts = timeouts.filter((x) => x.at > now);
      for (const x of due) x.fn();
      await settle();
    },
    /** `p`, once frames have let it settle (at most `max` of them). */
    async until<T>(p: Promise<T>, max = 50): Promise<T> {
      let over = false;
      const watched = p.finally(() => (over = true));
      for (let i = 0; i < max && !over; i++) await t.frame();
      if (!over) throw new Error("still under way after " + max + " frames");
      return watched;
    },
    /** Drop what is still asked for: a test's leftovers never reach the next. */
    clear(): void {
      tasks.clear();
      posted.splice(0);
      timeouts = [];
    },
  };
  return t;
}

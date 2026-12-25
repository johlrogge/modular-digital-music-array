/// <reference lib="deno.ns" />
// The Up next measurement's page driver (measure/upnext.ts) against a stub DevTools page whose probe
// keeps the probe's contract (measure/probe.ts) on a fake clock. On stage2, an Alt-move at 967 rows
// failed: the node took about 15 s to answer an edit of that length, and the driver asked the probe
// to give up on the key's edit after 10 s, a deadline of its own beside the run's call timeout.
import { assertEquals } from "./fakeNode.ts";
import type { Page } from "../measure/cdp.ts";
import type { EditAnswer, Probe } from "../measure/probe.ts";
import { pageDriver } from "../measure/upnext.ts";

/** Timers that fire only when the test moves the clock on. */
function fakeClock() {
  let now = 0;
  const timers: { at: number; fn: () => void }[] = [];
  return {
    after: (ms: number, fn: () => void) => void timers.push({ at: now + ms, fn }),
    advance(ms: number) {
      now += ms;
      for (const t of timers.filter((t) => t.at <= now)) {
        timers.splice(timers.indexOf(t), 1);
        t.fn();
      }
    },
  };
}

/**
 * A probe whose key sends an edit the node answers only when the test says so. As the probe's
 * contract has it, `keyed(timeoutMs)` with a deadline answers "not taken" with the queue as it was
 * once that passes; without one, it waits for the edit's answer.
 */
function slowProbe(clock: ReturnType<typeof fakeClock>) {
  const before = ["a", "b"];
  const after = ["b", "a"];
  let answer: (a: EditAnswer) => void = () => {};
  const keyedCalls: unknown[][] = [];
  const probe: Partial<Probe> = {
    focusRow: () => true,
    armKey: () => {},
    keyed: (...args: unknown[]) => {
      keyedCalls.push(args);
      return new Promise<EditAnswer>((resolve) => {
        answer = resolve;
        const deadline = args[0];
        if (typeof deadline === "number") clock.after(deadline, () => resolve({ ok: false, queue: before, ms: null }));
      });
    },
  };
  return { probe, keyedCalls, answers: () => answer({ ok: true, queue: after, ms: 7 }) };
}

/** A DevTools page whose `window.__upnext.<call>(<args>)` reaches `probe`; anything else (the load check, the probe's install) is true. */
function stubPage(probe: Partial<Probe>): { page: Page; sent: string[] } {
  const sent: string[] = [];
  const page: Page = {
    send: async (method) => (sent.push(method), {}),
    evaluate: async <T>(expression: string): Promise<T> => {
      const call = expression.match(/^window\.__upnext\.(\w+)\((.*)\)$/s);
      if (!call) return true as T;
      const fn = probe[call[1] as keyof Probe] as ((...a: unknown[]) => unknown) | undefined;
      if (!fn) throw new Error("the stub probe has no " + call[1]);
      return (await fn(...JSON.parse("[" + call[2] + "]"))) as T;
    },
  };
  return { page, sent };
}

const settle = () => new Promise((r) => setTimeout(r, 0));

Deno.test("an Alt-move waits for its edit's answer however long the node takes: the run's call timeout is its one deadline", async () => {
  const clock = fakeClock();
  const { probe, keyedCalls, answers } = slowProbe(clock);
  const { page, sent } = stubPage(probe);
  const driver = await pageDriver(page, "http://192.0.2.7", 1);
  const move = driver.altMove(1, "ArrowUp");
  await settle();
  assertEquals(sent.filter((m) => m === "Input.dispatchKeyEvent").length, 2);
  clock.advance(15_000); // stage2 at 967 rows
  await settle();
  answers();
  assertEquals(await move, { ok: true, queue: ["b", "a"], ms: 7 });
  assertEquals(keyedCalls, [[]]);
});

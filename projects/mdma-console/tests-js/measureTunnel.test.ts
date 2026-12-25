/// <reference lib="deno.ns" />
// The Up next measurement's way to the node (measure/tunnel.ts): the ssh tunnel's arguments, the
// origin the harness uses through it, and the wait until it answers, on a fake clock and a fake forward.
import { assertEquals } from "./fakeNode.ts";
import { CONSOLE_PORT, type Forward, tunnelArgs, tunnelOrigin, waitForForward } from "../measure/tunnel.ts";

function fakeClock() {
  let now = 0;
  return {
    now: () => now,
    sleep: async (ms: number) => void (now += ms),
    timer: () => () => {},
  };
}

async function rejects(p: Promise<unknown>): Promise<string> {
  try {
    await p;
  } catch (e) {
    return e instanceof Error ? e.message : String(e);
  }
  throw new Error("expected a rejection");
}

/** A forward that answers from try `answersAt` on (never: Infinity), and whose ssh exits at try `exitsAt`. */
function forward(answersAt: number, exitsAt = Infinity) {
  let tries = 0;
  const f: Forward = {
    answers: async () => ++tries >= answersAt,
    exited: () => (tries >= exitsAt ? "ssh exited 255: Could not resolve hostname" : null),
  };
  return { f, tries: () => tries };
}

Deno.test("the tunnel forwards a port on 127.0.0.1 to the console's port 80 on the node, as admin, over IPv4", () => {
  assertEquals(CONSOLE_PORT, 80);
  assertEquals(tunnelArgs("mdma-stage2.local", 40123), [
    "-4",
    "-N",
    "-o",
    "ExitOnForwardFailure=yes",
    "-o",
    "BatchMode=yes",
    "-o",
    "ConnectTimeout=10",
    "-L",
    "127.0.0.1:40123:localhost:80",
    "admin@mdma-stage2.local",
  ]);
});

Deno.test("through the tunnel, the node is at 127.0.0.1 on the forwarded port", () => {
  assertEquals(tunnelOrigin(40123), "http://127.0.0.1:40123");
});

Deno.test("the wait ends once the forward answers", async () => {
  const { f, tries } = forward(3);
  await waitForForward(f, 20_000, fakeClock());
  assertEquals(tries(), 3);
});

Deno.test("an ssh that exits before the forward answers fails the wait with what it said", async () => {
  const { f } = forward(Infinity, 2);
  assertEquals(await rejects(waitForForward(f, 20_000, fakeClock())), "the ssh tunnel did not come up: ssh exited 255: Could not resolve hostname");
});

Deno.test("a forward that never answers fails the wait at its deadline", async () => {
  const clock = fakeClock();
  const { f } = forward(Infinity);
  assertEquals(await rejects(waitForForward(f, 1_000, clock)), "the ssh tunnel did not answer in 1 s");
  assertEquals(clock.now(), 1_000);
});

Deno.test("Ctrl-C while the tunnel comes up ends the wait", async () => {
  const stop = new AbortController();
  stop.abort();
  const { f, tries } = forward(1);
  assertEquals(await rejects(waitForForward(f, 1_000, fakeClock(), stop.signal)), "interrupted");
  assertEquals(tries(), 0);
});

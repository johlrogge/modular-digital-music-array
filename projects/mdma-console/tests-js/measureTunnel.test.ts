/// <reference lib="deno.ns" />
// The Up next measurement's way to the node (measure/tunnel.ts): the ssh tunnel's arguments, the
// origin the harness uses through it, the check that the console answers, the wait until it does,
// and ssh's life (start, stop, what it says) with a fake ssh on a fake clock.
import { assertEquals, fakeNode, settle } from "./fakeNode.ts";
import {
  consoleAnswers,
  CONSOLE_PORT,
  type Forward,
  FORWARD_WAIT_MS,
  KILL_AFTER_MS,
  openTunnel,
  type SshChild,
  tunnelArgs,
  tunnelOrigin,
  waitForForward,
} from "../measure/tunnel.ts";

/** Time moves only when someone sleeps or the test calls `advance`; timers due by then fire. */
function fakeClock() {
  let now = 0;
  const timers = new Set<{ at: number; fn: () => void }>();
  const advance = (ms: number) => {
    now += ms;
    for (const t of [...timers].filter((t) => t.at <= now).sort((a, b) => a.at - b.at)) {
      timers.delete(t);
      t.fn();
    }
  };
  return {
    now: () => now,
    sleep: async (ms: number) => advance(ms),
    timer(ms: number, fn: () => void) {
      const t = { at: now + ms, fn };
      timers.add(t);
      return () => void timers.delete(t);
    },
    advance,
    pending: () => timers.size,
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

/** A fake ssh: it exits when the test says (or on the signals in `diesOn`); its stderr closes as it exits. */
function fakeSsh(diesOn: Deno.Signal[] = ["SIGTERM", "SIGKILL"]) {
  let exit!: (s: { code: number }) => void;
  let out!: ReadableStreamDefaultController<Uint8Array>;
  const signals: Deno.Signal[] = [];
  let gone = false;
  const ssh = {
    args: [] as string[],
    signals,
    say: (text: string) => out.enqueue(new TextEncoder().encode(text)),
    exit(code: number) {
      if (gone) return;
      gone = true;
      out.close();
      exit({ code });
    },
    child: {
      status: new Promise<{ code: number }>((r) => (exit = r)),
      kill(sig: Deno.Signal) {
        if (gone) throw new TypeError("child process has already terminated");
        signals.push(sig);
        if (diesOn.includes(sig)) ssh.exit(sig === "SIGKILL" ? 137 : 143);
      },
      stderr: new ReadableStream<Uint8Array>({ start: (c) => void (out = c) }),
    } as SshChild,
  };
  return ssh;
}

/** openTunnel's deps around `ssh`, port 40123, answering as `answers` says. */
function deps(ssh: ReturnType<typeof fakeSsh>, clock: ReturnType<typeof fakeClock>, answers: () => Promise<boolean>) {
  return {
    spawn: (args: string[]) => ((ssh.args = args), ssh.child),
    freePort: () => 40123,
    answers: (origin: string) => (origin === "http://127.0.0.1:40123" ? answers() : Promise.resolve(false)),
    clock,
  };
}

Deno.test("the tunnel forwards a port on 127.0.0.1 to the console's port 80 on the node, as admin, over IPv4, on its own connection", () => {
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
    "-o",
    "ControlMaster=no",
    "-o",
    "ControlPath=none",
    "-o",
    "ServerAliveInterval=5",
    "-o",
    "ServerAliveCountMax=3",
    "-L",
    "127.0.0.1:40123:localhost:80",
    "admin@mdma-stage2.local",
  ]);
});

Deno.test("through the tunnel, the node is at 127.0.0.1 on the forwarded port", () => {
  assertEquals(tunnelOrigin(40123), "http://127.0.0.1:40123");
});

Deno.test("the console answers only with a player answer from GET /api/player", async () => {
  const check = async (answer: Parameters<typeof fakeNode>[0][string]) => {
    const node = fakeNode({ "GET /api/player": answer });
    try {
      return await consoleAnswers("");
    } finally {
      node.restore();
    }
  };
  assertEquals(await check({ status: 200, body: { state: "paused", queue: [] } }), true);
  assertEquals(await check({ status: 502, body: { state: "paused", queue: [] } }), false);
  assertEquals(await check({ status: 200, body: "<html>some other server</html>" }), false);
  assertEquals(await check({ status: 200, body: { state: "paused" } }), false);
  assertEquals(await check({ status: 200, body: null }), false);
  assertEquals(await check("offline"), false);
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

Deno.test("an ssh that exits as the forward answers is no tunnel", async () => {
  const { f } = forward(1, 1);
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

Deno.test("an open tunnel runs ssh with the tunnel's arguments, is up while ssh runs, and says why once it exits", async () => {
  const ssh = fakeSsh();
  const clock = fakeClock();
  let tries = 0;
  const t = await openTunnel("mdma-stage2.local", deps(ssh, clock, async () => ++tries >= 2));
  assertEquals([t.origin, ssh.args], ["http://127.0.0.1:40123", tunnelArgs("mdma-stage2.local", 40123)]);
  assertEquals(t.exited(), null);
  ssh.say("client_loop: send disconnect: Broken pipe\n");
  ssh.exit(255);
  await settle();
  assertEquals(t.exited(), "ssh exited 255: client_loop: send disconnect: Broken pipe");
  await t.close();
  assertEquals(ssh.signals, []); // already gone: nothing to stop
});

Deno.test("close sends SIGTERM, and SIGKILL only once 5 s pass without an exit; a second close is the same close", async () => {
  const ssh = fakeSsh(["SIGKILL"]); // ignores SIGTERM
  const clock = fakeClock();
  const t = await openTunnel("n", deps(ssh, clock, async () => true));
  let closed = false;
  const first = t.close().then(() => void (closed = true));
  const second = t.close();
  await settle();
  assertEquals([ssh.signals, closed], [["SIGTERM"], false]);
  clock.advance(KILL_AFTER_MS - 1);
  await settle();
  assertEquals([ssh.signals, closed], [["SIGTERM"], false]);
  clock.advance(1);
  await Promise.all([first, second]);
  assertEquals([ssh.signals, closed], [["SIGTERM", "SIGKILL"], true]);
  await t.close();
  assertEquals(ssh.signals, ["SIGTERM", "SIGKILL"]);
});

Deno.test("an ssh that stops on SIGTERM is not killed, and its SIGKILL timer is cancelled", async () => {
  const ssh = fakeSsh();
  const clock = fakeClock();
  const t = await openTunnel("n", deps(ssh, clock, async () => true));
  await t.close();
  assertEquals([ssh.signals, clock.pending()], [["SIGTERM"], 0]);
});

Deno.test("a tunnel that never answers is stopped, and the error has what ssh said", async () => {
  const ssh = fakeSsh();
  const clock = fakeClock();
  ssh.say("Warning: remote port forwarding failed\n");
  const why = await rejects(openTunnel("n", deps(ssh, clock, async () => false)));
  assertEquals(why, "the ssh tunnel did not answer in " + FORWARD_WAIT_MS / 1000 + " s\n  ssh: Warning: remote port forwarding failed");
  assertEquals(ssh.signals, ["SIGTERM"]);
});

Deno.test("an ssh that exits before the forward answers is read to its end, and its exit and text are the error", async () => {
  const ssh = fakeSsh();
  const clock = fakeClock();
  const why = rejects(
    openTunnel("n", deps(ssh, clock, async () => {
      ssh.say("ssh: Could not resolve hostname n: ");
      ssh.say("Name or service not known\n");
      ssh.exit(255);
      await settle();
      return false;
    })),
  );
  assertEquals(await why, "the ssh tunnel did not come up: ssh exited 255: ssh: Could not resolve hostname n: Name or service not known");
  assertEquals(ssh.signals, []);
});

Deno.test("an ssh that exits just after the forward answered fails the opening", async () => {
  const ssh = fakeSsh();
  const clock = fakeClock();
  const why = await rejects(
    openTunnel("n", deps(ssh, clock, async () => {
      ssh.exit(255);
      await settle();
      return true;
    })),
  );
  assertEquals(why, "the ssh tunnel did not come up: ssh exited 255");
});

Deno.test("Ctrl-C while the tunnel comes up stops ssh", async () => {
  const ssh = fakeSsh();
  const stop = new AbortController();
  const clock = fakeClock();
  const why = await rejects(openTunnel("n", deps(ssh, clock, async () => (stop.abort(), false)), stop.signal));
  assertEquals([why, ssh.signals], ["interrupted", ["SIGTERM"]]);
});

/// <reference lib="deno.ns" />
// The way to a node's console for the Up next measurement (#274): an ssh tunnel, as the Pis are
// reached here. `.local` names may not resolve for Deno or Chromium (no mDNS where the harness runs),
// while ssh reaches the node through its own config and agent. The harness forwards a free port on
// 127.0.0.1 to the console on the node and speaks only to that; it never falls back to the bare name.
import type { Clock } from "./run.ts";

/** The console's port on the node: `--port 80` in void-packages/srcpkgs/mdma-console/files/mdma-console/run. */
export const CONSOLE_PORT = 80;

/** How long the forward has to answer: ssh's ConnectTimeout below, the login, and some slack. */
export const FORWARD_WAIT_MS = 20_000;

const POLL_MS = 250;

/** The origin the harness and the browser use once the tunnel on `port` is up. */
export const tunnelOrigin = (port: number): string => "http://127.0.0.1:" + port;

/**
 * ssh's arguments for a tunnel from 127.0.0.1:`port` to the console on `node`. BatchMode: the
 * tunnel runs detached from the terminal, so a password prompt would only hang; it fails instead.
 */
export function tunnelArgs(node: string, port: number): string[] {
  return [
    "-4",
    "-N",
    "-o",
    "ExitOnForwardFailure=yes",
    "-o",
    "BatchMode=yes",
    "-o",
    "ConnectTimeout=10",
    "-L",
    "127.0.0.1:" + port + ":localhost:" + CONSOLE_PORT,
    "admin@" + node,
  ];
}

export interface Forward {
  /** Whether the console answers through the forward now (any HTTP status). */
  answers(): Promise<boolean>;
  /** Why ssh is gone (its exit and what it said), or null while it runs. */
  exited(): string | null;
}

/** Wait until `f` answers; a throw if ssh exits first, `ms` pass, or `signal` aborts. */
export async function waitForForward(f: Forward, ms: number, clock: Clock, signal?: AbortSignal): Promise<void> {
  const end = clock.now() + ms;
  for (;;) {
    if (signal?.aborted) throw new Error("interrupted");
    const gone = f.exited();
    if (gone) throw new Error("the ssh tunnel did not come up: " + gone);
    if (await f.answers()) return;
    const after = f.exited();
    if (after) throw new Error("the ssh tunnel did not come up: " + after);
    if (clock.now() >= end) throw new Error("the ssh tunnel did not answer in " + ms / 1000 + " s");
    await clock.sleep(POLL_MS);
  }
}

/** An open tunnel: the origin to use, and a close that stops ssh (idempotent). */
export interface Tunnel {
  origin: string;
  close(): Promise<void>;
}

function sshEnv(): Record<string, string> {
  const env: Record<string, string> = {};
  for (const name of ["PATH", "HOME", "USER", "SSH_AUTH_SOCK"]) {
    const v = Deno.env.get(name);
    if (v !== undefined) env[name] = v;
  }
  return env;
}

/** A free port on 127.0.0.1 (ExitOnForwardFailure fails the tunnel if something takes it first). */
function freePort(): number {
  const l = Deno.listen({ hostname: "127.0.0.1", port: 0 });
  const port = (l.addr as Deno.NetAddr).port;
  l.close();
  return port;
}

/**
 * Open a tunnel to the console on `node` and wait until it answers. ssh runs in its own process
 * group (detached), so a Ctrl-C at the terminal does not take the tunnel down before the restore.
 * A tunnel that does not come up is stopped and thrown.
 */
export async function openTunnel(node: string, clock: Clock, signal?: AbortSignal): Promise<Tunnel> {
  const port = freePort();
  const origin = tunnelOrigin(port);
  let child: Deno.ChildProcess;
  try {
    child = new Deno.Command("ssh", {
      args: tunnelArgs(node, port),
      // Only what ssh needs to find its config and the session's agent: Deno refuses to pass the devenv
      // shell's LD_LIBRARY_PATH to a restricted --allow-run.
      clearEnv: true,
      env: sshEnv(),
      detached: true,
      stdin: "null",
      stdout: "null",
      stderr: "piped",
    }).spawn();
  } catch (e) {
    throw new Error("could not start ssh for the tunnel to " + node + ": " + e);
  }
  let said = "";
  const drained = (async () => {
    const reader = child.stderr.pipeThrough(new TextDecoderStream()).getReader();
    for (;;) {
      const { value, done } = await reader.read();
      if (done) return;
      said += value;
    }
  })().catch(() => {});
  let gone: string | null = null;
  const status = child.status.then((s) => {
    gone = "ssh exited " + s.code;
    return s;
  });
  let closing: Promise<void> | null = null;
  const close = () =>
    (closing ??= (async () => {
      if (!gone) {
        try {
          child.kill("SIGTERM");
        } catch { /* already gone */ }
        const cancel = clock.timer(5_000, () => {
          try {
            child.kill("SIGKILL");
          } catch { /* already gone */ }
        });
        await status;
        cancel();
      }
      await drained;
    })());
  const forward: Forward = {
    answers: async () => {
      try {
        const res = await fetch(origin + "/", { signal: AbortSignal.timeout(2_000) });
        await res.body?.cancel();
        return true;
      } catch {
        return false;
      }
    },
    exited: () => (gone ? gone + (said.trim() ? ": " + said.trim() : "") : null),
  };
  try {
    await waitForForward(forward, FORWARD_WAIT_MS, clock, signal);
  } catch (e) {
    await close();
    // What ssh said may have arrived only as it was stopped.
    const msg = e instanceof Error ? e.message : String(e);
    throw new Error(msg + (said.trim() && !msg.includes(said.trim()) ? "\n  ssh: " + said.trim() : ""));
  }
  return { origin, close };
}

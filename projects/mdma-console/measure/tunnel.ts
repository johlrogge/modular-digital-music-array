/// <reference lib="deno.ns" />
// The way to a node's console for the Up next measurement (#274): an ssh tunnel, as the Pis are
// reached here. `.local` names may not resolve for Deno or Chromium (no mDNS where the harness runs),
// while ssh reaches the node through its own config and agent. The harness forwards a free port on
// 127.0.0.1 to the console on the node and speaks only to that; it never falls back to the bare name.
// What ssh is (spawn, the free port, the readiness check, time) comes in through `TunnelDeps`, so
// the tunnel's life is tested in memory; `realTunnel` is the real one.
import type { Clock } from "./run.ts";

/** The console's port on the node: `--port 80` in void-packages/srcpkgs/mdma-console/files/mdma-console/run. */
export const CONSOLE_PORT = 80;

/** How long the forward has to answer: ssh's ConnectTimeout below, the login, and some slack. */
export const FORWARD_WAIT_MS = 20_000;

/** How long a closed ssh has after SIGTERM before it gets SIGKILL. */
export const KILL_AFTER_MS = 5_000;

const POLL_MS = 250;

/** The origin the harness and the browser use once the tunnel on `port` is up. */
export const tunnelOrigin = (port: number): string => "http://127.0.0.1:" + port;

/**
 * ssh's arguments for a tunnel from 127.0.0.1:`port` to the console on `node`. BatchMode: the
 * tunnel runs detached from the terminal, so a password prompt would only hang; it fails instead.
 * No ControlMaster: the tunnel is its own connection, so closing it stops it, and a shared master
 * (from the ssh config) neither keeps it alive nor is taken down with it. ServerAlive: a link that
 * goes dead (Wi-Fi drops, the Pi hangs) ends ssh within about 15 s, well inside a call's timeout,
 * so the restore sees the tunnel down and reopens it rather than waiting on a stalled forward.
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
    "-o",
    "ControlMaster=no",
    "-o",
    "ControlPath=none",
    "-o",
    "ServerAliveInterval=5",
    "-o",
    "ServerAliveCountMax=3",
    "-L",
    "127.0.0.1:" + port + ":localhost:" + CONSOLE_PORT,
    "admin@" + node,
  ];
}

export interface Forward {
  /** Whether the console answers through the forward now. */
  answers(): Promise<boolean>;
  /** Why ssh is gone (its exit and what it said), or null while it runs. */
  exited(): string | null;
}

/** Wait until `f` answers with ssh still running; a throw if ssh exits, `ms` pass, or `signal` aborts. */
export async function waitForForward(f: Forward, ms: number, clock: Clock, signal?: AbortSignal): Promise<void> {
  const end = clock.now() + ms;
  for (;;) {
    if (signal?.aborted) throw new Error("interrupted");
    const gone = f.exited();
    if (gone) throw new Error("the ssh tunnel did not come up: " + gone);
    const ok = await f.answers();
    // An answer from a tunnel whose ssh exited as it came is no tunnel.
    const after = f.exited();
    if (after) throw new Error("the ssh tunnel did not come up: " + after);
    if (ok) return;
    if (clock.now() >= end) throw new Error("the ssh tunnel did not answer in " + ms / 1000 + " s");
    await clock.sleep(POLL_MS);
  }
}

/**
 * Whether the console answers at `origin`: GET /api/player is a 2xx whose body is a player answer
 * (a state and a queue). Any other server on the port, or an error page, is not the console.
 */
export async function consoleAnswers(origin: string, timeoutMs = 2_000): Promise<boolean> {
  try {
    const res = await fetch(origin + "/api/player", { signal: AbortSignal.timeout(timeoutMs) });
    const text = await res.text();
    if (!res.ok) return false;
    const body = JSON.parse(text) as { state?: unknown; queue?: unknown } | null;
    return typeof body?.state === "string" && Array.isArray(body.queue);
  } catch {
    return false;
  }
}

/** An open tunnel: the origin to use, whether ssh is gone, and a close that stops ssh (idempotent). */
export interface Tunnel {
  origin: string;
  /** Why ssh is gone ("ssh exited <code>: <what it said>"), or null while it runs. */
  exited(): string | null;
  close(): Promise<void>;
}

/** The ssh process, as the tunnel uses it. */
export interface SshChild {
  status: Promise<{ code: number }>;
  kill(signal: Deno.Signal): void;
  stderr: ReadableStream<Uint8Array>;
}

export interface TunnelDeps {
  /** Start ssh with `args`. */
  spawn(args: string[]): SshChild;
  freePort(): number;
  /** Whether the console answers at `origin` (consoleAnswers). */
  answers(origin: string): Promise<boolean>;
  clock: Clock;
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
 * The real ssh. It runs detached, in its own process group, so a Ctrl-C at the terminal reaches only
 * the harness, which restores Up next through the tunnel and then closes it. The price: a harness
 * killed outright (kill -9, a crash past every `finally`) leaves ssh running, as it does Chromium
 * (cdp.ts); `pkill -f 'ssh .*-L 127.0.0.1:'` stops it. Deno has no way to keep ssh in our group
 * with SIGINT ignored, short of a shell wrapper that the restricted --allow-run would have to allow.
 */
export function realTunnel(clock: Clock): TunnelDeps {
  return {
    spawn: (args) =>
      new Deno.Command("ssh", {
        args,
        // Only what ssh needs to find its config and the session's agent: Deno refuses to pass the devenv
        // shell's LD_LIBRARY_PATH to a restricted --allow-run.
        clearEnv: true,
        env: sshEnv(),
        detached: true,
        stdin: "null",
        stdout: "null",
        stderr: "piped",
      }).spawn(),
    freePort,
    answers: (origin) => consoleAnswers(origin),
    clock,
  };
}

/** Open a tunnel to the console on `node` and wait until it answers. A tunnel that does not come up is stopped and thrown, with what ssh said. */
export async function openTunnel(node: string, deps: TunnelDeps, signal?: AbortSignal): Promise<Tunnel> {
  const port = deps.freePort();
  const origin = tunnelOrigin(port);
  let child: SshChild;
  try {
    child = deps.spawn(tunnelArgs(node, port));
  } catch (e) {
    throw new Error("could not start ssh for the tunnel to " + node + ": " + e);
  }
  let said = "";
  // Read to the end, so the pipe never fills and what ssh says last is kept.
  const drained = (async () => {
    const reader = child.stderr.getReader();
    const decoder = new TextDecoder();
    for (;;) {
      const { value, done } = await reader.read();
      if (done) return void (said += decoder.decode());
      said += decoder.decode(value, { stream: true });
    }
  })().catch(() => {});
  let code: number | null = null;
  const status = child.status.then((s) => void (code = s.code));
  const exited = () => (code === null ? null : "ssh exited " + code + (said.trim() ? ": " + said.trim() : ""));
  const kill = (sig: Deno.Signal) => {
    try {
      child.kill(sig);
    } catch { /* already gone */ }
  };
  let closing: Promise<void> | null = null;
  const close = () =>
    (closing ??= (async () => {
      if (code === null) {
        kill("SIGTERM");
        const cancel = deps.clock.timer(KILL_AFTER_MS, () => kill("SIGKILL"));
        await status;
        cancel();
      }
      await drained;
    })());
  try {
    await waitForForward({ answers: () => deps.answers(origin), exited }, FORWARD_WAIT_MS, deps.clock, signal);
  } catch (e) {
    await close();
    // What ssh said may have arrived only as it was stopped.
    const msg = e instanceof Error ? e.message : String(e);
    const text = said.trim();
    throw new Error(msg + (text && !msg.includes(text) ? "\n  ssh: " + text : ""));
  }
  return { origin, exited, close };
}

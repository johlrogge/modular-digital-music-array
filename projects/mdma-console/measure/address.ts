/// <reference lib="deno.ns" />
// The way to a node's console for the Up next measurement (#274): its address, from the ssh config.
// `.local` names may not resolve for Deno or Chromium (no mDNS where the harness runs), while the ssh
// config names each Pi's address, and the console answers plain HTTP there. So the harness asks
// `ssh -G <node>` for the hostname ssh itself would connect to, and speaks only to that address;
// it never falls back to anything else. What ssh -G prints and whether the console answers come in
// through `AddressDeps`, so the resolution is tested in memory; `realAddress` is the real one.

/** The `hostname` line of `ssh -G`'s output (ssh's lower-case keys, one per line), or null if it has none. */
export function sshHostname(out: string): string | null {
  for (const line of out.split("\n")) {
    const m = line.match(/^hostname\s+(\S+)\s*$/);
    if (m) return m[1];
  }
  return null;
}

/**
 * The console's origin at `host`, an address or a name (an IPv6 address in brackets). No port: the
 * console listens on HTTP's own, 80 (`--port 80` in void-packages/srcpkgs/mdma-console/files/mdma-console/run).
 */
export function consoleOrigin(host: string): string {
  return "http://" + (host.includes(":") ? "[" + host + "]" : host);
}

/**
 * Whether the console answers at `origin`: GET /api/player is a 2xx whose body is a player answer
 * (a state and a queue). Any other server on the port, or an error page, is not the console.
 */
export async function consoleAnswers(origin: string, timeoutMs = 5_000): Promise<boolean> {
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

/** What `ssh -G` did: its exit code and what it printed. */
export interface SshConfig {
  code: number;
  stdout: string;
  stderr: string;
}

export interface AddressDeps {
  /** Run `ssh -G <node>`. */
  sshG(node: string): Promise<SshConfig>;
  /** Whether the console answers at `origin` (consoleAnswers). */
  answers(origin: string): Promise<boolean>;
}

/** The real ssh -G and fetch. ssh finds its config through the user's passwd entry: no environment is passed. */
export const realAddress: AddressDeps = {
  async sshG(node) {
    const out = await new Deno.Command("ssh", {
      args: ["-G", node],
      // Deno refuses to pass the devenv shell's LD_LIBRARY_PATH to a restricted --allow-run.
      clearEnv: true,
      stdin: "null",
      stdout: "piped",
      stderr: "piped",
    }).output();
    const text = new TextDecoder();
    return { code: out.code, stdout: text.decode(out.stdout), stderr: text.decode(out.stderr) };
  },
  answers: (origin) => consoleAnswers(origin),
};

/** A node name as ssh takes it: letters, digits, '.', '-' and '_', never an option. */
const NODE_NAME = /^[A-Za-z0-9][A-Za-z0-9._-]*$/;

/**
 * The origin of the console on `node`: the hostname `ssh -G` gives for it, checked to answer as the
 * console. A throw if ssh -G fails or names no host, or if the console does not answer there; when
 * the hostname is the node's name unchanged (the ssh config has no address for it), the throw says so.
 */
export async function connect(node: string, deps: AddressDeps): Promise<string> {
  if (!NODE_NAME.test(node)) throw new Error("not a node name: " + JSON.stringify(node));
  let g: SshConfig;
  try {
    g = await deps.sshG(node);
  } catch (e) {
    throw new Error("could not run ssh -G " + node + ": " + (e instanceof Error ? e.message : String(e)));
  }
  if (g.code !== 0) throw new Error("ssh -G " + node + " exited " + g.code + (g.stderr.trim() ? ": " + g.stderr.trim() : ""));
  const host = sshHostname(g.stdout);
  if (!host) throw new Error("ssh -G " + node + " printed no hostname");
  const origin = consoleOrigin(host);
  if (await deps.answers(origin)) return origin;
  if (host === node) {
    throw new Error(
      "ssh -G " + node + " gives no address for it, only its name, and the console does not answer at " + origin +
        " (a .local name does not resolve for Deno here): give " + node + " a HostName in the ssh config",
    );
  }
  throw new Error("the console on " + node + " does not answer at " + origin + " (its address from ssh -G)");
}

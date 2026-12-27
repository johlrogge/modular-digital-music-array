/// <reference lib="deno.ns" />
// The way to a node's console for the Up next measurement (#274): its address from the ssh config.
// `.local` names may not resolve for Deno or Chromium (no mDNS where the harness runs), while the ssh
// config names each Pi's address, and the console answers plain HTTP there. The address is resolved
// once, by scripts/deploy/node-address.sh (`ssh -G`), in the recipe, which also allows Deno only that
// address; the harness gets it as an argument, builds the origin and checks that the console answers.
// It never falls back to anything else.

/**
 * The console's origin at `address`, an address or a name (an IPv6 address in brackets). No port: the
 * console listens on HTTP's own, 80 (`--port 80` in void-packages/srcpkgs/mdma-console/files/mdma-console/run).
 */
export function consoleOrigin(address: string): string {
  return "http://" + (address.includes(":") ? "[" + address + "]" : address);
}

/** A permission Deno refused: the harness was not allowed the address, which is a mistake to say, not a console that is down. */
const refused = (e: unknown) => e instanceof Deno.errors.NotCapable || e instanceof Deno.errors.PermissionDenied;

/**
 * Whether the console answers at `origin`: GET /api/player is a 2xx whose body is a player answer
 * (a state and a queue). Any other server on the port, an error page or no answer is not the console;
 * a refused permission is thrown.
 */
export async function consoleAnswers(origin: string, timeoutMs = 5_000): Promise<boolean> {
  try {
    const res = await fetch(origin + "/api/player", { signal: AbortSignal.timeout(timeoutMs) });
    const text = await res.text();
    if (!res.ok) return false;
    const body = JSON.parse(text) as { state?: unknown; queue?: unknown } | null;
    return typeof body?.state === "string" && Array.isArray(body.queue);
  } catch (e) {
    if (refused(e)) throw e;
    return false;
  }
}

/** An address as node-address.sh prints one: a host name, an IPv4 or an IPv6 address. Nothing that could change the URL. */
const ADDRESS = /^[A-Za-z0-9][A-Za-z0-9._:-]*$/;

/**
 * The origin of the console on `node` at `address` (node-address.sh's), checked to answer as the
 * console. A throw if the address is malformed or the console does not answer; when the address is
 * the node's name unchanged (the ssh config has no address for it), the throw says so.
 */
export async function connect(node: string, address: string, answers = consoleAnswers): Promise<string> {
  if (!ADDRESS.test(address)) throw new Error("not an address for " + node + ": " + JSON.stringify(address));
  const origin = consoleOrigin(address);
  if (await answers(origin)) return origin;
  if (address.toLowerCase() === node.toLowerCase()) {
    throw new Error(
      "ssh -G " + node + " gives no address for it, only its name, and the console does not answer at " + origin +
        " (a .local name does not resolve for Deno here): give " + node + " a HostName in the ssh config",
    );
  }
  throw new Error("the console on " + node + " does not answer at " + origin + " (its address from ssh -G)");
}

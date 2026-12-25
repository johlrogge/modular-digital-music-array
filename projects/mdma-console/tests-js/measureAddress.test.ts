/// <reference lib="deno.ns" />
// The Up next measurement's way to the node (measure/address.ts): the node's address from `ssh -G`,
// the origin the harness uses at it, and the check that the console answers there, with a fake ssh -G.
import { assertEquals, fakeNode } from "./fakeNode.ts";
import { type AddressDeps, connect, consoleAnswers, consoleOrigin, type SshConfig, sshHostname } from "../measure/address.ts";

async function rejects(p: Promise<unknown>): Promise<string> {
  try {
    await p;
  } catch (e) {
    return e instanceof Error ? e.message : String(e);
  }
  throw new Error("expected a rejection");
}

/** ssh -G's output for a host whose config gives `hostname` (as ssh prints it: lower-case keys, the hostname among them). */
const printed = (hostname: string) => "user admin\nhostname " + hostname + "\nport 22\naddressfamily inet\n";

/** connect's deps: ssh -G answers `config`; the console answers at the origins in `answering`. What was asked is kept. */
function deps(config: SshConfig | Error, answering: string[] = []) {
  const asked = { ssh: [] as string[], origins: [] as string[] };
  const d: AddressDeps = {
    sshG: async (node) => {
      asked.ssh.push(node);
      if (config instanceof Error) throw config;
      return config;
    },
    answers: async (origin) => (asked.origins.push(origin), answering.includes(origin)),
  };
  return { d, asked };
}

const ok = (stdout: string): SshConfig => ({ code: 0, stdout, stderr: "" });

Deno.test("the hostname is ssh -G's hostname line, whatever else it prints", () => {
  assertEquals(sshHostname(printed("192.0.2.7")), "192.0.2.7");
  assertEquals(sshHostname("hostbasedauthentication no\nhostname 192.0.2.7\n"), "192.0.2.7");
  assertEquals(sshHostname("user admin\nport 22\n"), null);
});

Deno.test("the console is at plain HTTP on the address, an IPv6 one in brackets", () => {
  assertEquals(consoleOrigin("192.0.2.7"), "http://192.0.2.7");
  assertEquals(consoleOrigin("2001:db8::7"), "http://[2001:db8::7]");
  assertEquals(consoleOrigin("node.example"), "http://node.example");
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

Deno.test("the node is reached at the address its ssh config gives, once the console answers there", async () => {
  const { d, asked } = deps(ok(printed("192.0.2.7")), ["http://192.0.2.7"]);
  assertEquals(await connect("mdma-stage2.local", d), "http://192.0.2.7");
  assertEquals(asked, { ssh: ["mdma-stage2.local"], origins: ["http://192.0.2.7"] });
});

Deno.test("a console that does not answer at the address fails the connect, naming the node and the address", async () => {
  const { d } = deps(ok(printed("192.0.2.7")));
  assertEquals(await rejects(connect("mdma-stage2.local", d)), "the console on mdma-stage2.local does not answer at http://192.0.2.7 (its address from ssh -G)");
});

Deno.test("a config with no address for the node fails loudly, and the name is tried nowhere else", async () => {
  const { d, asked } = deps(ok(printed("mdma-stage2.local")));
  assertEquals(
    await rejects(connect("mdma-stage2.local", d)),
    "ssh -G mdma-stage2.local gives no address for it, only its name, and the console does not answer at http://mdma-stage2.local" +
      " (a .local name does not resolve for Deno here): give mdma-stage2.local a HostName in the ssh config",
  );
  assertEquals(asked.origins, ["http://mdma-stage2.local"]);
});

Deno.test("a name the config leaves unchanged is used if the console answers at it (a name that resolves)", async () => {
  const { d } = deps(ok(printed("node.example")), ["http://node.example"]);
  assertEquals(await connect("node.example", d), "http://node.example");
});

Deno.test("an ssh -G that fails, prints no hostname or cannot run fails the connect, and nothing is asked of the node", async () => {
  for (
    const [config, why] of [
      [{ code: 255, stdout: "", stderr: "command-line line 0: garbled\n" }, "ssh -G n exited 255: command-line line 0: garbled"],
      [ok("user admin\n"), "ssh -G n printed no hostname"],
      [new Error("ssh: not found"), "could not run ssh -G n: ssh: not found"],
    ] as const
  ) {
    const { d, asked } = deps(config);
    assertEquals(await rejects(connect("n", d)), why);
    assertEquals(asked.origins, []);
  }
});

Deno.test("a node name that is not a host name (an ssh option) is refused before ssh runs", async () => {
  const { d, asked } = deps(ok(printed("192.0.2.7")), ["http://192.0.2.7"]);
  assertEquals(await rejects(connect("-oProxyCommand=x", d)), 'not a node name: "-oProxyCommand=x"');
  assertEquals(asked.ssh, []);
});

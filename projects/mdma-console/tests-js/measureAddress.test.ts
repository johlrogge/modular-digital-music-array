/// <reference lib="deno.ns" />
// The Up next measurement's way to the node (measure/address.ts): the origin the harness uses at the
// address node-address.sh gives, and the check that the console answers there.
import { assertEquals, fakeNode } from "./fakeNode.ts";
import { connect, consoleAnswers, consoleOrigin } from "../measure/address.ts";

async function rejects(p: Promise<unknown>): Promise<unknown> {
  try {
    await p;
  } catch (e) {
    return e;
  }
  throw new Error("expected a rejection");
}

const why = async (p: Promise<unknown>) => {
  const e = await rejects(p);
  return e instanceof Error ? e.message : String(e);
};

/** A check that the console answers at the origins in `answering`; what it was asked is kept. */
function answering(...origins: string[]) {
  const asked: string[] = [];
  return { asked, answers: async (origin: string) => (asked.push(origin), origins.includes(origin)) };
}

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

Deno.test("an address Deno was not allowed is thrown, not taken for a console that is down", async () => {
  const inner = globalThis.fetch;
  try {
    for (const refusal of [new Deno.errors.NotCapable("Requires net access to \"192.0.2.7:80\""), new Deno.errors.PermissionDenied("net")]) {
      globalThis.fetch = (() => Promise.reject(refusal)) as typeof fetch;
      assertEquals((await rejects(consoleAnswers("http://192.0.2.7"))) === refusal, true);
    }
  } finally {
    globalThis.fetch = inner;
  }
});

Deno.test("the node is reached at its address once the console answers there", async () => {
  const a = answering("http://192.0.2.7");
  assertEquals(await connect("mdma-stage2.local", "192.0.2.7", a.answers), "http://192.0.2.7");
  assertEquals(a.asked, ["http://192.0.2.7"]);
});

Deno.test("a console that does not answer at the address fails the connect, naming the node and the address", async () => {
  assertEquals(
    await why(connect("mdma-stage2.local", "192.0.2.7", answering().answers)),
    "the console on mdma-stage2.local does not answer at http://192.0.2.7 (its address from ssh -G)",
  );
});

Deno.test("a config with no address for the node fails loudly, whatever the name's case, and nothing else is tried", async () => {
  for (const address of ["mdma-stage2.local", "MDMA-Stage2.local"]) {
    const a = answering();
    assertEquals(
      await why(connect("mdma-stage2.local", address, a.answers)),
      "ssh -G mdma-stage2.local gives no address for it, only its name, and the console does not answer at http://" + address +
        " (a .local name does not resolve for Deno here): give mdma-stage2.local a HostName in the ssh config",
    );
    assertEquals(a.asked, ["http://" + address]);
  }
});

Deno.test("a name the config leaves unchanged is used if the console answers at it (a name that resolves)", async () => {
  assertEquals(await connect("node.example", "node.example", answering("http://node.example").answers), "http://node.example");
});

Deno.test("an address that could change the URL is refused before anything is asked", async () => {
  const a = answering("http://192.0.2.7");
  assertEquals(await why(connect("n", "192.0.2.7/evil", a.answers)), 'not an address for n: "192.0.2.7/evil"');
  assertEquals(await why(connect("n", "", a.answers)), 'not an address for n: ""');
  assertEquals(a.asked, []);
});

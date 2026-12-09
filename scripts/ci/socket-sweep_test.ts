import { isLeftover, MAX_AGE_MS, pidOf, socketRoot, sweepSocketRoot } from "./socket-sweep.ts";

// No external assert dependency: the CI shell may be offline.
function assertEquals(actual: unknown, expected: unknown) {
  const a = JSON.stringify(actual);
  const e = JSON.stringify(expected);
  if (a !== e) throw new Error(`expected ${e}, got ${a}`);
}

Deno.test("the root is under TMPDIR, or /tmp without one, and named for the uid", () => {
  assertEquals(socketRoot("/run/user/1000/", 1000), "/run/user/1000/mdma-ts-1000");
  assertEquals(socketRoot(undefined, 42), "/tmp/mdma-ts-42");
  assertEquals(socketRoot("", 42), "/tmp/mdma-ts-42");
});

Deno.test("the pid is the number a test dir name starts with", () => {
  assertEquals(pidOf("1234-cli-AbC123"), 1234);
  assertEquals(pidOf("cli-1234"), null);
  assertEquals(pidOf("notes"), null);
});

Deno.test("with /proc, a dead pid is a leftover and a live one is not; foreign names never are", () => {
  const alive = (pid: number) => pid === 7;
  assertEquals(isLeftover("7-cli-x", 0, 0, alive), false);
  assertEquals(isLeftover("8-cli-x", 0, 0, alive), true);
  assertEquals(isLeftover("stray", 0, 0, alive), false);
});

Deno.test("without /proc, age decides", () => {
  const now = 10 * MAX_AGE_MS;
  assertEquals(isLeftover("8-cli-x", now - MAX_AGE_MS - 1, now, null), true);
  assertEquals(isLeftover("8-cli-x", now - 1000, now, null), false);
});

async function deadPid(): Promise<number> {
  const child = new Deno.Command("true").spawn();
  await child.status;
  return child.pid;
}

Deno.test("the sweep removes the dir of a dead pid and leaves the current pid's alone", async () => {
  const root = await Deno.makeTempDir({ prefix: "sweep-test." });
  try {
    const dead = `${await deadPid()}-cli-aaaa`;
    const live = `${Deno.pid}-cli-bbbb`;
    for (const name of [dead, live, "stray"]) {
      await Deno.mkdir(`${root}/${name}`);
      await Deno.writeTextFile(`${root}/${name}/x.sock`, "");
    }

    const swept = await sweepSocketRoot(root);

    assertEquals(swept, [dead]);
    const left = [];
    for await (const e of Deno.readDir(root)) left.push(e.name);
    assertEquals(left.sort(), [live, "stray"].sort());
  } finally {
    await Deno.remove(root, { recursive: true });
  }
});

Deno.test("a root that does not exist is nothing to sweep", async () => {
  assertEquals(await sweepSocketRoot("/nonexistent-mdma-sweep-root"), []);
});

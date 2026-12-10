import {
  type Entry,
  formatBytes,
  parseArgs,
  parseUnitName,
  planPrune,
  prune,
} from "./target-prune.ts";

// No external assert dependency: the CI shell may be offline.
function assertEquals(actual: unknown, expected: unknown) {
  const a = JSON.stringify(actual);
  const e = JSON.stringify(expected);
  if (a !== e) throw new Error(`expected ${e}, got ${a}`);
}

const H1 = "0123456789abcdef";
const H2 = "1123456789abcdef";
const H3 = "2123456789abcdef";
const H4 = "3123456789abcdef";

Deno.test("a unit name is the crate stem and hash, extension and lib prefix ignored", () => {
  assertEquals(parseUnitName(`libserde-${H1}.rlib`), {
    stem: "serde",
    hash: H1,
  });
  assertEquals(parseUnitName(`libserde-${H1}.rmeta`), {
    stem: "serde",
    hash: H1,
  });
  assertEquals(parseUnitName(`serde-${H1}.d`), { stem: "serde", hash: H1 });
  assertEquals(parseUnitName(`my_crate-${H1}`), { stem: "my_crate", hash: H1 });
  assertEquals(parseUnitName(`libfoo-bar-${H1}.so`), {
    stem: "foo-bar",
    hash: H1,
  });
  assertEquals(parseUnitName("CACHEDIR.TAG"), null);
  assertEquals(parseUnitName("foo-nothex"), null);
});

function e(name: string, mtime: number, size = 10): Entry {
  return { name, mtime, size };
}

Deno.test("the newest K units per stem are kept, the rest go", () => {
  const entries = [
    e(`libfoo-${H1}.rlib`, 1),
    e(`libfoo-${H1}.rmeta`, 2),
    e(`foo-${H1}.d`, 2),
    e(`libfoo-${H2}.rlib`, 5),
    e(`libfoo-${H3}.rlib`, 9, 100),
    e(`foo-${H3}.d`, 9, 1),
  ];
  const plan = planPrune(entries, 2);
  assertEquals(plan.remove.sort(), [
    `foo-${H1}.d`,
    `libfoo-${H1}.rlib`,
    `libfoo-${H1}.rmeta`,
  ]);
  assertEquals(plan.bytes, 30);
});

Deno.test("a unit is as new as its newest file", () => {
  const entries = [
    e(`libfoo-${H1}.rlib`, 1),
    e(`foo-${H1}.d`, 100),
    e(`libfoo-${H2}.rlib`, 50),
    e(`libfoo-${H3}.rlib`, 60),
  ];
  assertEquals(planPrune(entries, 2).remove, [`libfoo-${H2}.rlib`]);
});

Deno.test("stems are pruned independently and unrecognised names are kept", () => {
  const entries = [
    e(`liba-${H1}.rlib`, 1),
    e(`libb-${H2}.rlib`, 2),
    e("CACHEDIR.TAG", 0),
    e(`libc-${H1}.rlib`, 1),
    e(`libc-${H2}.rlib`, 2),
    e(`libc-${H3}.rlib`, 3),
    e(`libc-${H4}.rlib`, 4),
  ];
  assertEquals(planPrune(entries, 2).remove.sort(), [
    `libc-${H1}.rlib`,
    `libc-${H2}.rlib`,
  ]);
});

Deno.test("keeping more than exists removes nothing", () => {
  assertEquals(planPrune([e(`libfoo-${H1}.rlib`, 1)], 2), {
    remove: [],
    bytes: 0,
  });
});

Deno.test("bytes are human readable", () => {
  assertEquals(formatBytes(0), "0 B");
  assertEquals(formatBytes(1536), "1.5 KiB");
  assertEquals(formatBytes(29 * 1024 ** 3), "29.0 GiB");
});

Deno.test("arguments: target defaults to target, flags and keep are parsed", () => {
  assertEquals(parseArgs([]), {
    target: "target",
    coverage: false,
    dryRun: false,
    keep: 2,
  });
  assertEquals(
    parseArgs([
      "--coverage",
      "--dry-run",
      "--keep",
      "3",
      ".worktrees/x/target",
    ]),
    {
      target: ".worktrees/x/target",
      coverage: true,
      dryRun: true,
      keep: 3,
    },
  );
});

async function write(path: string, text: string, mtimeSec: number) {
  await Deno.mkdir(path.substring(0, path.lastIndexOf("/")), {
    recursive: true,
  });
  await Deno.writeTextFile(path, text);
  await Deno.utime(path, mtimeSec, mtimeSec);
}

async function names(dir: string): Promise<string[]> {
  const out: string[] = [];
  for await (const d of Deno.readDir(dir)) out.push(d.name);
  return out.sort();
}

async function exists(path: string): Promise<boolean> {
  try {
    await Deno.lstat(path);
    return true;
  } catch {
    return false;
  }
}

Deno.test("prune on disk: dry run deletes nothing, a real run prunes and spares the rest", async () => {
  const root = await Deno.makeTempDir({ prefix: "target-prune-test." });
  try {
    const t = `${root}/target`;
    await write(`${t}/debug/incremental/foo-abc/data`, "xxxx", 1);
    for (const [h, m] of [[H1, 1], [H2, 2], [H3, 3]] as const) {
      await write(`${t}/debug/deps/libfoo-${h}.rlib`, "rlib", m);
      await write(`${t}/debug/build/foo-${h}/out`, "out", m);
      await write(`${t}/debug/.fingerprint/foo-${h}/inv`, "fp", m);
    }
    await write(`${t}/debug/foo`, "binary", 1);
    await write(`${t}/llvm-cov-target/debug/x`, "cov", 1);
    await write(`${root}/outside/libfoo-${H1}.rlib`, "keep", 1);

    const dry = await prune({
      target: t,
      coverage: true,
      dryRun: true,
      keep: 2,
    });
    assertEquals(dry.map((c) => [c.name, c.removed.length > 0]), [
      ["incremental", true],
      ["deps", true],
      ["build", true],
      ["fingerprint", true],
      ["coverage", true],
    ]);
    assertEquals(await exists(`${t}/debug/incremental`), true);
    assertEquals(await exists(`${t}/debug/deps/libfoo-${H1}.rlib`), true);
    assertEquals(await exists(`${t}/llvm-cov-target`), true);

    await prune({ target: t, coverage: false, dryRun: false, keep: 2 });
    assertEquals(await exists(`${t}/debug/incremental`), false);
    assertEquals(await names(`${t}/debug/deps`), [
      `libfoo-${H2}.rlib`,
      `libfoo-${H3}.rlib`,
    ]);
    assertEquals(await names(`${t}/debug/build`), [`foo-${H2}`, `foo-${H3}`]);
    assertEquals(await names(`${t}/debug/.fingerprint`), [
      `foo-${H2}`,
      `foo-${H3}`,
    ]);
    assertEquals(await exists(`${t}/debug/foo`), true);
    assertEquals(await exists(`${t}/llvm-cov-target`), true);
    assertEquals(await exists(`${root}/outside/libfoo-${H1}.rlib`), true);

    await prune({ target: t, coverage: true, dryRun: false, keep: 2 });
    assertEquals(await exists(`${t}/llvm-cov-target`), false);
  } finally {
    await Deno.remove(root, { recursive: true });
  }
});

Deno.test("a unit directory's own newer mtime does not override its older files", async () => {
  const root = await Deno.makeTempDir({ prefix: "target-prune-test." });
  try {
    const t = `${root}/target`;
    // H1's files are the oldest, but its directory looks the newest.
    for (const [h, m] of [[H1, 1], [H2, 2], [H3, 3]] as const) {
      await write(`${t}/debug/build/foo-${h}/out`, "out", m);
    }
    await Deno.utime(`${t}/debug/build/foo-${H1}`, 1000, 1000);
    await prune({ target: t, coverage: false, dryRun: false, keep: 2 });
    assertEquals(await names(`${t}/debug/build`), [`foo-${H2}`, `foo-${H3}`]);
  } finally {
    await Deno.remove(root, { recursive: true });
  }
});

Deno.test("a target dir that does not exist is nothing to prune", async () => {
  const cats = await prune({
    target: "/nonexistent-mdma-target",
    coverage: true,
    dryRun: false,
    keep: 2,
  });
  assertEquals(
    cats.every((c) => c.removed.length === 0 && c.bytes === 0),
    true,
  );
});

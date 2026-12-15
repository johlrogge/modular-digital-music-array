import { type CheckFindings, fatalFindings, leakFindings, MAX_LISTED_LEAKS } from "./tmp-leaks.ts";

// No external assert dependency: the CI shell may be offline.
function assertEquals(actual: unknown, expected: unknown) {
  const a = JSON.stringify(actual);
  const e = JSON.stringify(expected);
  if (a !== e) throw new Error(`expected ${e}, got ${a}`);
}

Deno.test("no leftovers gives no findings", () => {
  assertEquals(leakFindings([], 0), []);
});

Deno.test("leftovers are listed sorted under a header pointing at #209 and TempDir", () => {
  const f = leakFindings(["b.sock", "a.txt"], 2);
  assertEquals(f.length, 3);
  assertEquals(f[0].includes("#209") && f[0].includes("tempfile::TempDir") && f[0].includes("2 entries"), true);
  assertEquals(f.slice(1), ["  a.txt", "  b.sock"]);
});

Deno.test("the listing is capped at 50 and says how many more", () => {
  const entries = Array.from({ length: 60 }, (_, i) => `f${String(i).padStart(2, "0")}`);
  const f = leakFindings(entries, 75);
  assertEquals(f.length, 1 + MAX_LISTED_LEAKS + 1);
  assertEquals(f[f.length - 1], "  ... and 25 more");
});

Deno.test("an empty socket root is not a leak", () => {
  assertEquals(leakFindings(["mdma-ts-1000"], 1), []);
});

Deno.test("what is inside the socket root is a leak, listed relative to TMPDIR", () => {
  const f = leakFindings(["mdma-ts-1000", "mdma-ts-1000/123-cli-ab12"], 2);
  assertEquals(f.length, 2);
  assertEquals(f[0].includes("1 entries"), true);
  assertEquals(f[1], "  mdma-ts-1000/123-cli-ab12");
});

const found = (over: Partial<CheckFindings>): CheckFindings => ({
  missing: [],
  coverage: [],
  warnings: [],
  gains: [],
  atBest: 0,
  info: [],
  leaks: [],
  ...over,
});

Deno.test("leaks fail the check locally and in CI", () => {
  const f = found({ leaks: ["leak"] });
  assertEquals(fatalFindings(f, false), ["leak"]);
  assertEquals(fatalFindings(f, true), ["leak"]);
});

Deno.test("coverage fails only in CI, missing always, info never", () => {
  const f = found({ missing: ["m"], coverage: ["c"], info: ["i"] });
  assertEquals(fatalFindings(f, false), ["m"]);
  assertEquals(fatalFindings(f, true), ["m", "c"]);
});

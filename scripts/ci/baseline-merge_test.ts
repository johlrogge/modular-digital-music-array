import { type Baseline, compare, mergeBaseline, nextCoverageCommit } from "./baseline-merge.ts";

// No external assert dependency: the CI shell may be offline.
function assertEquals(actual: unknown, expected: unknown) {
  const a = JSON.stringify(actual);
  const e = JSON.stringify(expected);
  if (a !== e) throw new Error(`expected ${e}, got ${a}`);
}

const base: Baseline = {
  measured_at: "2026-11-01",
  commit: "abc",
  console_js_tests: 35,
  crates: {
    a: { tests: 10, line_coverage_pct: 90 },
    b: { tests: 5, line_coverage_pct: null },
  },
};
const tests = { a: { tests: 12 }, b: { tests: 5 } };

Deno.test("coverage_commit comes from the file (shortened), else carries over, else absent", () => {
  const full = "f20843aa" + "0".repeat(32);
  assertEquals(nextCoverageCommit(base, full), "f20843aa");
  assertEquals(nextCoverageCommit({ ...base, coverage_commit: "1234abcd" }, null), "1234abcd");
  assertEquals(nextCoverageCommit(base, null), undefined);
  assertEquals(nextCoverageCommit(null, null), undefined);
});

Deno.test("coverage is taken from the file as-is, even below the old value within tolerance", () => {
  const m = mergeBaseline(base, tests, 35, { a: { line_coverage_pct: 89.95 } });
  assertEquals(m.crates.a, { tests: 12, line_coverage_pct: 89.95 });
  assertEquals(m.decreases, []);
});

Deno.test("coverage above the old value is taken", () => {
  const m = mergeBaseline(base, tests, 35, { a: { line_coverage_pct: 91.45 } });
  assertEquals(m.crates.a.line_coverage_pct, 91.45);
});

Deno.test("coverage drop beyond tolerance is a decrease, and is still taken", () => {
  const m = mergeBaseline(base, tests, 35, { a: { line_coverage_pct: 89.8 } });
  assertEquals(m.decreases.length, 1);
  assertEquals(m.crates.a.line_coverage_pct, 89.8);
});

Deno.test("crate missing from the coverage file keeps its old coverage", () => {
  const m = mergeBaseline(base, tests, 35, { b: { line_coverage_pct: 50 } });
  assertEquals(m.crates.a.line_coverage_pct, 90);
  assertEquals(m.crates.b.line_coverage_pct, 50);
});

Deno.test("no coverage file leaves coverage untouched; new crate gets null", () => {
  const m = mergeBaseline(base, { ...tests, c: { tests: 3 } }, 35, null);
  assertEquals(m.crates.a.line_coverage_pct, 90);
  assertEquals(m.crates.b.line_coverage_pct, null);
  assertEquals(m.crates.c, { tests: 3, line_coverage_pct: null });
});

Deno.test("update records lower test counts as measured, no allowDecrease needed", () => {
  const lower = { a: { tests: 8 }, b: { tests: 5 } };
  const m = mergeBaseline(base, lower, 30, null);
  assertEquals(m.crates.a.tests, 8);
  assertEquals(m.console_js_tests, 30);
  assertEquals(m.decreases, []);
});

Deno.test("update records higher test counts too", () => {
  const m = mergeBaseline(base, { a: { tests: 20 }, b: { tests: 5 } }, 40, null);
  assertEquals(m.crates.a.tests, 20);
  assertEquals(m.console_js_tests, 40);
});

Deno.test("lower count with a coverage drop: only the coverage is a decrease", () => {
  const lower = { a: { tests: 8 }, b: { tests: 5 } };
  const m = mergeBaseline(base, lower, 30, { a: { line_coverage_pct: 80 } });
  assertEquals(m.decreases.length, 1);
  assertEquals(m.crates.a, { tests: 8, line_coverage_pct: 80 });
});

Deno.test("a crate gone from the workspace is a decrease", () => {
  const m = mergeBaseline(base, { a: { tests: 10 } }, 35, null);
  assertEquals(m.decreases.length, 1);
  assertEquals(Object.keys(m.crates), ["a"]);
});

const cur = (a: number, cov: number | null, js = 35) => ({
  crates: { a: { tests: a, line_coverage_pct: cov }, b: { tests: 5, line_coverage_pct: null } },
  console_js_tests: js,
});

const clean = { missing: [], coverage: [], info: [] };

Deno.test("compare: equal or better is clean", () => {
  assertEquals(compare(base, cur(10, 90), true), clean);
  assertEquals(compare(base, cur(11, 90.05), true), clean);
});

Deno.test("compare: test count drop is info only, never a failing finding", () => {
  const f = compare(base, cur(9, 90), true);
  assertEquals(f.missing, []);
  assertEquals(f.coverage, []);
  assertEquals(f.info.length, 1);
});

Deno.test("compare: coverage drop beyond tolerance is a coverage finding", () => {
  assertEquals(compare(base, cur(10, 89.95), true), clean);
  const f = compare(base, cur(10, 89.8), true);
  assertEquals(f.missing, []);
  assertEquals(f.coverage.length, 1);
});

Deno.test("compare: coverage ignored when unavailable or unmeasured", () => {
  assertEquals(compare(base, cur(10, 50), false), clean);
  assertEquals(compare(base, cur(10, null), true), clean);
});

Deno.test("compare: crate gone is a missing finding", () => {
  const c = cur(10, 90);
  delete (c.crates as Record<string, unknown>).b;
  const f = compare(base, c, true);
  assertEquals(f.missing.length, 1);
  assertEquals(f.coverage, []);
});

Deno.test("compare: console JS count drop is info only", () => {
  const f = compare(base, cur(10, 90, 34), true);
  assertEquals(f.missing, []);
  assertEquals(f.coverage, []);
  assertEquals(f.info.length, 1);
});

Deno.test("compare: lower count and lower coverage: only coverage fails", () => {
  const f = compare(base, cur(9, 80), true);
  assertEquals(f.missing, []);
  assertEquals(f.coverage.length, 1);
  assertEquals(f.info.length, 1);
});

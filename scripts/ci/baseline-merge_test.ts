import {
  annotation,
  type Baseline,
  compare,
  COVERAGE_SLACK_PCT,
  coverageStatus,
  coverageSummary,
  mergeBaseline,
  nextCoverageCommit,
} from "./baseline-merge.ts";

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

Deno.test("update: a measurement below the mark never lowers it", () => {
  const m = mergeBaseline(base, tests, 35, { a: { line_coverage_pct: 89.95 } });
  assertEquals(m.crates.a, { tests: 12, line_coverage_pct: 90 });
  assertEquals(m.decreases, []);
  assertEquals(m.raised, []);
  assertEquals(m.below, ["a 89.95% is 0.05 below its best 90.00%; fix it in the next change"]);
});

Deno.test("update: far below the mark also keeps it, and is not a decrease", () => {
  const m = mergeBaseline(base, tests, 35, { a: { line_coverage_pct: 50 } });
  assertEquals(m.crates.a.line_coverage_pct, 90);
  assertEquals(m.decreases, []);
  assertEquals(m.below.length, 1);
});

Deno.test("update: a measurement above the mark raises it", () => {
  const m = mergeBaseline(base, tests, 35, { a: { line_coverage_pct: 91.45 } });
  assertEquals(m.crates.a.line_coverage_pct, 91.45);
  assertEquals(m.raised.length, 1);
  assertEquals(m.below, []);
});

Deno.test("update: the mark only rises over successive updates", () => {
  let b: Baseline = base;
  for (const pct of [91, 90.5, 92, 89, 92]) {
    const m = mergeBaseline(b, tests, 35, { a: { line_coverage_pct: pct } });
    b = { ...b, crates: m.crates };
  }
  assertEquals(b.crates.a.line_coverage_pct, 92);
});

Deno.test("update: an unmeasured mark takes the measurement", () => {
  const m = mergeBaseline(base, tests, 35, { b: { line_coverage_pct: 40 } });
  assertEquals(m.crates.b.line_coverage_pct, 40);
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

Deno.test("lower count with a coverage drop: counts recorded, mark kept, no decrease", () => {
  const lower = { a: { tests: 8 }, b: { tests: 5 } };
  const m = mergeBaseline(base, lower, 30, { a: { line_coverage_pct: 80 } });
  assertEquals(m.decreases, []);
  assertEquals(m.crates.a, { tests: 8, line_coverage_pct: 90 });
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

const clean = { missing: [], coverage: [], warnings: [], gains: [], atBest: 1, info: [] };

Deno.test("the slack is 0.3 points", () => {
  assertEquals(COVERAGE_SLACK_PCT, 0.3);
});

Deno.test("status: more than 0.3 below fails, within warns, equal is best, above can be recorded", () => {
  assertEquals(coverageStatus(94.3, 93.99), { status: "fail", gap: 0.31 });
  assertEquals(coverageStatus(94.3, 94.0), { status: "warn", gap: 0.3 });
  assertEquals(coverageStatus(94.3, 94.29), { status: "warn", gap: 0.01 });
  assertEquals(coverageStatus(94.3, 94.3), { status: "best", gap: 0 });
  assertEquals(coverageStatus(94.3, 94.5), { status: "above", gap: 0.2 });
});

Deno.test("compare: at the mark is clean", () => {
  assertEquals(compare(base, cur(10, 90), true), clean);
});

Deno.test("compare: above the mark passes and says it can be recorded", () => {
  const f = compare(base, cur(11, 90.25), true);
  assertEquals(f.coverage, []);
  assertEquals(f.warnings, []);
  assertEquals(f.gains, [
    "a 90.25% is 0.25 above its best 90.00%; record it with just test-baseline-update --coverage-from <CI file>",
  ]);
});

Deno.test("compare: test count drop is info only, never a failing finding", () => {
  const f = compare(base, cur(9, 90), true);
  assertEquals(f.missing, []);
  assertEquals(f.coverage, []);
  assertEquals(f.info.length, 1);
});

Deno.test("compare: within 0.3 below the mark passes with a warning naming crate, %, mark and gap", () => {
  const f = compare(base, cur(10, 89.8), true);
  assertEquals(f.coverage, []);
  assertEquals(f.warnings, ["a 89.80% is 0.20 below its best 90.00%; fix it in the next change"]);
  assertEquals(compare(base, cur(10, 89.7), true).warnings.length, 1); // exactly 0.3: warns
});

Deno.test("compare: more than 0.3 below the mark fails", () => {
  const f = compare(base, cur(10, 89.69), true);
  assertEquals(f.missing, []);
  assertEquals(f.warnings, []);
  assertEquals(f.coverage, [
    "a 89.69% is 0.31 below its best 90.00%, more than the 0.3 allowed; raise its coverage again",
  ]);
});

Deno.test("summary counts each kind", () => {
  const two: Baseline = { ...base, crates: { ...base.crates, c: { tests: 1, line_coverage_pct: 50 } } };
  const f = compare(two, {
    crates: { ...cur(10, 89.9).crates, c: { tests: 1, line_coverage_pct: 49 } },
    console_js_tests: 35,
  }, true);
  assertEquals(
    coverageSummary(f),
    "Coverage: 1 more than 0.3 below their best, 1 within 0.3 below (warnings), 0 at their best, 0 above (can be recorded).",
  );
});

Deno.test("annotation: workflow command under GitHub Actions, % escaped", () => {
  assertEquals(
    annotation("warning", "mdma-usb 94.10% is 0.20 below its best 94.30%; fix it in the next change", true),
    "::warning title=coverage::mdma-usb 94.10%25 is 0.20 below its best 94.30%25; fix it in the next change",
  );
  assertEquals(annotation("error", "a\nb", true), "::error title=coverage::a%0Ab");
});

Deno.test("annotation: plain line outside GitHub Actions", () => {
  assertEquals(annotation("warning", "a 1.00% is 0.10 below", false), "warning: a 1.00% is 0.10 below");
  assertEquals(annotation("notice", "x", false), "notice: x");
});

Deno.test("compare: coverage ignored when unavailable or unmeasured", () => {
  const none = { ...clean, atBest: 0 };
  assertEquals(compare(base, cur(10, 50), false), none);
  assertEquals(compare(base, cur(10, null), true), none);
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

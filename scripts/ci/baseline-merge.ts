// Pure ratchet logic for quality/test-baseline.json, kept free of I/O so Deno
// tests can cover it (baseline-merge_test.ts). Used by test-baseline.ts.

// Coverage may drop by this many percentage points without failing (rounding noise).
export const COVERAGE_TOLERANCE_PCT = 0.1;

export interface Crate {
  tests: number;
  line_coverage_pct: number | null;
}

export interface Baseline {
  measured_at: string;
  commit: string;
  // Short commit CI measured the coverage at; absent until a --coverage-from update.
  coverage_commit?: string;
  console_js_tests: number;
  crates: Record<string, Crate>;
  allowed_decreases?: { date: string; commit: string; coverage_commit?: string; reason: string }[];
}

// The coverage commit for the next baseline: the (short) one from the coverage
// file when given, otherwise carried over from the old baseline (may be absent).
export function nextCoverageCommit(
  base: Baseline | null,
  coverageCommit: string | null,
): string | undefined {
  return coverageCommit !== null ? coverageCommit.slice(0, 8) : base?.coverage_commit;
}

export interface Merged {
  crates: Record<string, Crate>;
  console_js_tests: number;
  // Every way the result is lower than the old baseline, human-readable.
  decreases: string[];
}

export interface Findings {
  // Crates in the baseline but gone from the workspace.
  missing: string[];
  // Coverage below the baseline beyond the tolerance.
  coverage: string[];
  // Test counts and the console JS count below the baseline: informational only,
  // never failing (coverage is the gate; a removed test that mattered lowers it).
  info: string[];
}

// The rules shared by `check` and `update`: every way `current` falls below
// `base`, human-readable, split into missing-crate, coverage and info findings so
// callers can treat them differently. Coverage is only compared when coverageAvailable
// and both values are known; reporting a missing coverage measurement is the caller's job.
export function compare(
  base: Baseline,
  current: { crates: Record<string, Crate>; console_js_tests: number },
  coverageAvailable: boolean,
): Findings {
  const missing: string[] = [];
  const coverage: string[] = [];
  const info: string[] = [];
  for (const [name, b] of Object.entries(base.crates)) {
    const cur = current.crates[name];
    if (!cur) {
      missing.push(`${name}: in the baseline but no longer in the workspace (just test-baseline-update --allow-decrease "<reason>")`);
      continue;
    }
    if (cur.tests < b.tests) info.push(`${name}: tests ${cur.tests} (baseline ${b.tests}), info only`);
    if (
      coverageAvailable && b.line_coverage_pct !== null && cur.line_coverage_pct !== null &&
      cur.line_coverage_pct < b.line_coverage_pct - COVERAGE_TOLERANCE_PCT
    ) {
      coverage.push(
        `${name}: coverage ${cur.line_coverage_pct}% < baseline ${b.line_coverage_pct}% (tolerance ${COVERAGE_TOLERANCE_PCT})`,
      );
    }
  }
  if (current.console_js_tests < base.console_js_tests) {
    info.push(`console_js_tests: ${current.console_js_tests} (baseline ${base.console_js_tests}), info only`);
  }
  return { missing, coverage, info };
}

// Merge a local measurement (test counts, console JS count) with coverage taken
// from CI's measured file into the next baseline.
//
// - Test counts and the console JS count are recorded as measured, up or down
//   (information only; they do not gate). allowDecrease does not affect them.
// - Coverage comes only from `coverageFrom`, taken as-is (no "keep the higher
//   old value"). A crate missing from it, or without `coverageFrom`, keeps its old
//   coverage; a new crate then gets null ("not measured yet", which `check`
//   already handles by comparing test counts only).
// - A coverage drop beyond the tolerance counts as a decrease.
export function mergeBaseline(
  base: Baseline | null,
  measuredTests: Record<string, { tests: number }>,
  consoleJsTests: number,
  coverageFrom: Record<string, { line_coverage_pct: number | null }> | null,
): Merged {
  const crates: Record<string, Crate> = {};
  const current: Record<string, Crate> = {};
  for (const name of Object.keys(measuredTests).sort()) {
    const cur = measuredTests[name].tests;
    const old = base?.crates[name];
    const ci = coverageFrom?.[name]?.line_coverage_pct ?? null;
    current[name] = { tests: cur, line_coverage_pct: ci };
    crates[name] = {
      tests: cur,
      line_coverage_pct: ci ?? old?.line_coverage_pct ?? null,
    };
  }
  const found = base
    ? compare(base, { crates: current, console_js_tests: consoleJsTests }, coverageFrom !== null)
    : { missing: [], coverage: [], info: [] };
  const decreases = [...found.missing, ...found.coverage];
  return { crates, console_js_tests: consoleJsTests, decreases };
}

// Pure ratchet logic for quality/test-baseline.json, kept free of I/O so Deno
// tests can cover it (baseline-merge_test.ts). Used by test-baseline.ts.
//
// Coverage policy (high-water mark): a crate's `line_coverage_pct` in the baseline is
// the highest coverage CI ever measured for it. It only rises: `update --coverage-from`
// replaces it when a measurement beats it, and no command lowers it. `check` fails a
// crate more than COVERAGE_SLACK_PCT below its mark, warns within the slack (fix it in
// the next change), and notes a crate above its mark (it can be recorded).

// How far below its best a crate's coverage may be and still pass (with a warning).
export const COVERAGE_SLACK_PCT = 0.3;

export interface Crate {
  tests: number;
  // In the baseline: the best coverage measured (high-water mark). In a measurement:
  // the coverage measured. null: not measured (yet).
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

export type CoverageStatus = "fail" | "warn" | "best" | "above";

// Percentage points, rounded to the hundredths the measurements carry, so float
// noise (94.3 - 94.0 = 0.299999...) never decides a verdict.
function points(x: number): number {
  return Math.round(x * 100) / 100;
}

// Where `current` stands against the crate's `best`: more than the slack below fails,
// within the slack below warns, equal is at its best, higher can be recorded.
export function coverageStatus(best: number, current: number): { status: CoverageStatus; gap: number } {
  const gap = points(best - current);
  if (gap > COVERAGE_SLACK_PCT) return { status: "fail", gap };
  if (gap > 0) return { status: "warn", gap };
  if (gap === 0) return { status: "best", gap: 0 };
  return { status: "above", gap: -gap };
}

const pct = (x: number) => x.toFixed(2);

export function coverageMessage(name: string, best: number, current: number): string {
  const { status, gap } = coverageStatus(best, current);
  const head = `${name} ${pct(current)}%`;
  switch (status) {
    case "fail":
      return `${head} is ${pct(gap)} below its best ${pct(best)}%, more than the ${COVERAGE_SLACK_PCT} allowed; raise its coverage again`;
    case "warn":
      return `${head} is ${pct(gap)} below its best ${pct(best)}%; fix it in the next change`;
    case "best":
      return `${head} is at its best`;
    case "above":
      return `${head} is ${pct(gap)} above its best ${pct(best)}%; record it with just test-baseline-update --coverage-from <CI file>`;
  }
}

export type AnnotationLevel = "error" | "warning" | "notice";

// One coverage finding as a line: a GitHub Actions workflow command (shown as an
// annotation on the run) when githubActions, otherwise plain text.
export function annotation(level: AnnotationLevel, message: string, githubActions: boolean): string {
  if (!githubActions) return `${level}: ${message}`;
  // Workflow command data escapes % and line breaks.
  const data = message.replace(/%/g, "%25").replace(/\r/g, "%0D").replace(/\n/g, "%0A");
  return `::${level} title=coverage::${data}`;
}

export interface Findings {
  // Crates in the baseline but gone from the workspace.
  missing: string[];
  // Coverage more than COVERAGE_SLACK_PCT below the crate's best.
  coverage: string[];
  // Coverage below the crate's best, within COVERAGE_SLACK_PCT: passes, with a warning.
  warnings: string[];
  // Coverage above the crate's best: can be recorded with update --coverage-from.
  gains: string[];
  // Crates whose coverage was compared and equals their best.
  atBest: number;
  // Test counts and the console JS count below the baseline: informational only,
  // never failing (coverage is the gate; a removed test that mattered lowers it).
  info: string[];
}

// One line for the end of the check output.
export function coverageSummary(f: Findings): string {
  return `Coverage: ${f.coverage.length} more than ${COVERAGE_SLACK_PCT} below their best, ` +
    `${f.warnings.length} within ${COVERAGE_SLACK_PCT} below (warnings), ` +
    `${f.atBest} at their best, ${f.gains.length} above (can be recorded).`;
}

// The rules shared by `check` and `update`: how `current` stands against `base`,
// human-readable, split into missing-crate, coverage (fail), warning, gain and info
// findings so callers can treat them differently. Coverage is only compared when
// coverageAvailable and both values are known; reporting a missing coverage
// measurement is the caller's job.
export function compare(
  base: Baseline,
  current: { crates: Record<string, Crate>; console_js_tests: number },
  coverageAvailable: boolean,
): Findings {
  const f: Findings = { missing: [], coverage: [], warnings: [], gains: [], atBest: 0, info: [] };
  for (const [name, b] of Object.entries(base.crates)) {
    const cur = current.crates[name];
    if (!cur) {
      f.missing.push(`${name}: in the baseline but no longer in the workspace (just test-baseline-update --allow-decrease "<reason>")`);
      continue;
    }
    if (cur.tests < b.tests) f.info.push(`${name}: tests ${cur.tests} (baseline ${b.tests}), info only`);
    if (!coverageAvailable || b.line_coverage_pct === null || cur.line_coverage_pct === null) continue;
    const message = coverageMessage(name, b.line_coverage_pct, cur.line_coverage_pct);
    switch (coverageStatus(b.line_coverage_pct, cur.line_coverage_pct).status) {
      case "fail":
        f.coverage.push(message);
        break;
      case "warn":
        f.warnings.push(message);
        break;
      case "best":
        f.atBest++;
        break;
      case "above":
        f.gains.push(message);
        break;
    }
  }
  if (current.console_js_tests < base.console_js_tests) {
    f.info.push(`console_js_tests: ${current.console_js_tests} (baseline ${base.console_js_tests}), info only`);
  }
  return f;
}

export interface Merged {
  crates: Record<string, Crate>;
  console_js_tests: number;
  // Every way the result is lower than the old baseline (crates gone), human-readable.
  decreases: string[];
  // Crates whose measured coverage beat their best: the new mark is recorded.
  raised: string[];
  // Crates measured below their best: the mark is kept.
  below: string[];
}

// Merge a local measurement (test counts, console JS count) with coverage taken
// from CI's measured file into the next baseline.
//
// - Test counts and the console JS count are recorded as measured, up or down
//   (information only; they do not gate). allowDecrease does not affect them.
// - Coverage comes only from `coverageFrom` and only ever raises a crate's mark:
//   the new value is max(old mark, measured). A measurement below the mark leaves the
//   mark as it is (reported in `below`). A crate missing from the file, or without
//   `coverageFrom`, keeps its mark; a new crate then gets null ("not measured yet",
//   which `check` handles by comparing test counts only).
// - A crate gone from the workspace counts as a decrease.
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
    const old = base?.crates[name]?.line_coverage_pct ?? null;
    const ci = coverageFrom?.[name]?.line_coverage_pct ?? null;
    current[name] = { tests: cur, line_coverage_pct: ci };
    crates[name] = {
      tests: cur,
      line_coverage_pct: old !== null && ci !== null ? Math.max(old, ci) : (ci ?? old),
    };
  }
  const found = base
    ? compare(base, { crates: current, console_js_tests: consoleJsTests }, coverageFrom !== null)
    : { missing: [], coverage: [], warnings: [], gains: [], atBest: 0, info: [] };
  return {
    crates,
    console_js_tests: consoleJsTests,
    decreases: found.missing,
    raised: found.gains,
    below: [...found.coverage, ...found.warnings],
  };
}

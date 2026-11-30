// Test baseline: measure per-crate test counts and line coverage, compare them
// to quality/test-baseline.json, and ratchet the baseline upward.
//
// Usage (via just; see quality/README.md):
//   deno run --allow-run --allow-read --allow-write --allow-env scripts/ci/test-baseline.ts check
//   deno run --allow-run --allow-read --allow-write --allow-env scripts/ci/test-baseline.ts update [--allow-decrease "<reason>"]
//
// Uses only tools already in the CI devenv shell (deno, cargo, git, sh), plus
// cargo-llvm-cov for coverage. The tests run once, instrumented (show-env flow),
// so a single run yields both counts and coverage; doc tests run but are not
// instrumented (that needs nightly). Without cargo-llvm-cov the script fails when
// CI is set; locally it warns and checks test counts only (crates with a numeric
// baseline coverage then fail with a clear message).

// Coverage may drop by this many percentage points without failing (rounding noise).
const COVERAGE_TOLERANCE_PCT = 0.1;

const BASELINE_PATH = "quality/test-baseline.json";
const CONSOLE_JS_DIR = "projects/mdma-console/tests-js/";
const PROFILE = ["polylith", "cargo", "--profile", "dev"];

interface Crate {
  tests: number;
  line_coverage_pct: number | null;
}

interface Baseline {
  measured_at: string;
  commit: string;
  console_js_tests: number;
  crates: Record<string, Crate>;
  allowed_decreases?: { date: string; commit: string; reason: string }[];
}

interface Measurement {
  crates: Record<string, Crate>;
  console_js_tests: number;
  coverage_available: boolean;
  tests_failed: boolean;
}

const root = Deno.cwd();
const IN_CI = (Deno.env.get("CI") ?? "") !== "" && Deno.env.get("CI") !== "false";

// The dev profile workspace includes the laptop-only GUI crates. Their
// Vulkan/Wayland/libudev deps are absent from the CI shell (devenv.nix isCI
// gate), so they are excluded from measurement everywhere: the baseline must be
// the same locally and in CI.
const EXCLUDED_CRATES = ["dj-workspace", "bevy-app"];
const WORKSPACE_ARGS = ["--workspace", ...EXCLUDED_CRATES.flatMap((c) => ["--exclude", c])].join(" ");

// Instrumented builds get their own target dir, so they don't evict the normal
// dev build artifacts (RUSTFLAGS differ) in target/.
const COV_TARGET_DIR = `${root}/target/llvm-cov-target`;
const COV_REPORT = `${COV_TARGET_DIR}/test-baseline-coverage.json`;

async function sh(script: string, env: Record<string, string> = {}) {
  const out = await new Deno.Command("sh", {
    args: ["-c", script],
    env,
    stdout: "piped",
    stderr: "piped",
  }).output();
  const dec = new TextDecoder();
  return { code: out.code, stdout: dec.decode(out.stdout), stderr: dec.decode(out.stderr) };
}

const cargo = (args: string) => `cargo ${PROFILE.join(" ")} ${args}`;

function basename(p: string): string {
  return p.split("/").pop() ?? p;
}

// Workspace members of the dev profile (minus EXCLUDED_CRATES): manifest path -> package name.
async function workspacePackages(): Promise<Record<string, string>> {
  const r = await sh(cargo("metadata --no-deps --format-version 1"));
  const json = r.stdout.split("\n").find((l) => l.startsWith("{"));
  if (r.code !== 0 || !json) {
    console.error(r.stderr);
    throw new Error("cargo metadata failed");
  }
  const meta = JSON.parse(json);
  const members = new Set<string>(meta.workspace_members);
  const byManifest: Record<string, string> = {};
  for (const p of meta.packages) {
    if (members.has(p.id) && !EXCLUDED_CRATES.includes(p.name)) byManifest[p.manifest_path] = p.name;
  }
  return byManifest;
}

async function llvmCovAvailable(): Promise<boolean> {
  return (await sh("cargo llvm-cov --version")).code === 0;
}

// Shell prefix that puts cargo test under coverage instrumentation (show-env flow),
// so one test run yields both the test counts and the coverage data.
function covPrefix(): string {
  return `export CARGO_TARGET_DIR='${COV_TARGET_DIR}' && eval "$(${cargo("llvm-cov show-env --export-prefix")} 2>/dev/null)" && `;
}

async function measureTests(withCoverage: boolean) {
  const byManifest = await workspacePackages();
  const crates: Record<string, Crate> = {};
  const pkgDirs: Record<string, string> = {};
  for (const [manifest, pkg] of Object.entries(byManifest)) {
    crates[pkg] = { tests: 0, line_coverage_pct: null };
    pkgDirs[pkg] = manifest.slice(0, manifest.lastIndexOf("/"));
  }
  const exeToPkg: Record<string, string> = {};
  const libToPkg: Record<string, string> = {};

  const prefix = withCoverage ? covPrefix() : "";
  if (withCoverage) {
    const clean = await sh(`export CARGO_TARGET_DIR='${COV_TARGET_DIR}' && ` + cargo("llvm-cov clean --workspace"));
    if (clean.code !== 0) {
      console.error(clean.stderr);
      throw new Error("cargo llvm-cov clean failed");
    }
  }

  const build = await sh(prefix + cargo(`test ${WORKSPACE_ARGS} --no-run --message-format=json`));
  for (const line of build.stdout.split("\n")) {
    if (!line.startsWith("{")) continue;
    let msg;
    try {
      msg = JSON.parse(line);
    } catch {
      continue;
    }
    if (msg.reason !== "compiler-artifact") continue;
    const pkg = byManifest[msg.manifest_path ?? ""];
    if (!pkg) continue;
    if (msg.executable) exeToPkg[basename(msg.executable)] = pkg;
    if ((msg.target?.kind ?? []).some((k: string) => k === "lib" || k === "rlib")) {
      libToPkg[msg.target.name.replace(/-/g, "_")] = pkg;
    }
  }
  if (build.code !== 0) {
    console.error(build.stderr);
    throw new Error("cargo test --no-run failed; fix the build before measuring");
  }

  // stderr and stdout merged so "Running"/"Doc-tests" lines stay ordered with results.
  const run = await sh(prefix + cargo(`test ${WORKSPACE_ARGS} --no-fail-fast`) + " 2>&1");
  let current: string | null = null;
  const unattributed: string[] = [];
  for (const line of run.stdout.split("\n")) {
    let m = line.match(/^\s*Running .*\(([^)]+)\)\s*$/);
    if (m) {
      current = exeToPkg[basename(m[1])] ?? null;
      if (!current) unattributed.push(line.trim());
      continue;
    }
    m = line.match(/^\s*Doc-tests (\S+)/);
    if (m) {
      current = libToPkg[m[1]] ?? null;
      if (!current) unattributed.push(line.trim());
      continue;
    }
    m = line.match(/^test result: \w+\. (\d+) passed/);
    if (m && current) {
      crates[current].tests += Number(m[1]);
      current = null;
    }
  }
  if (unattributed.length > 0) {
    throw new Error("could not attribute test binaries to a crate:\n  " + unattributed.join("\n  "));
  }
  if (run.code !== 0) console.error(run.stdout.split("\n").slice(-60).join("\n"));
  return { crates, pkgDirs, testsFailed: run.code !== 0 };
}

async function measureCoverage(
  crates: Record<string, Crate>,
  pkgDirs: Record<string, string>,
): Promise<void> {
  const cov = await sh(
    covPrefix() + cargo(`llvm-cov report --json --summary-only --output-path '${COV_REPORT}'`),
  );
  if (cov.code !== 0) {
    console.error(cov.stderr);
    throw new Error("cargo llvm-cov report failed");
  }
  const files = JSON.parse(await Deno.readTextFile(COV_REPORT)).data[0].files as {
    filename: string;
    summary: { lines: { count: number; covered: number } };
  }[];
  const totals: Record<string, { count: number; covered: number }> = {};
  const dirs = Object.entries(pkgDirs).sort((a, b) => b[1].length - a[1].length);
  for (const f of files) {
    const hit = dirs.find(([, d]) => f.filename.startsWith(d + "/"));
    if (!hit) continue;
    const t = (totals[hit[0]] ??= { count: 0, covered: 0 });
    t.count += f.summary.lines.count;
    t.covered += f.summary.lines.covered;
  }
  for (const pkg of Object.keys(crates)) {
    const t = totals[pkg];
    crates[pkg].line_coverage_pct = t && t.count > 0
      ? Math.round((t.covered / t.count) * 10000) / 100
      : 0;
  }
}

async function measureConsoleJs(): Promise<number> {
  const r = await new Deno.Command(Deno.execPath(), {
    args: ["test", CONSOLE_JS_DIR],
    env: { NO_COLOR: "1" },
    stdout: "piped",
    stderr: "piped",
  }).output();
  const text = new TextDecoder().decode(r.stdout) + new TextDecoder().decode(r.stderr);
  const m = text.match(/(?:ok|FAILED) \| (\d+) passed/);
  if (!m) throw new Error("could not read the deno test summary:\n" + text);
  return Number(m[1]);
}

async function measure(): Promise<Measurement> {
  const coverage_available = await llvmCovAvailable();
  if (!coverage_available) {
    if (IN_CI) {
      throw new Error(
        "cargo-llvm-cov is not available in CI; the devenv shell must provide it (nix/ci-base.nix)",
      );
    }
    console.warn("warning: cargo-llvm-cov not available; measuring test counts only");
  }
  const { crates, pkgDirs, testsFailed } = await measureTests(coverage_available);
  if (coverage_available) await measureCoverage(crates, pkgDirs);
  const console_js_tests = await measureConsoleJs();
  return { crates, console_js_tests, coverage_available, tests_failed: testsFailed };
}

async function loadBaseline(): Promise<Baseline> {
  try {
    return JSON.parse(await Deno.readTextFile(BASELINE_PATH));
  } catch {
    throw new Error(`cannot read ${BASELINE_PATH}; see quality/README.md`);
  }
}

// Every way the measurement falls below the baseline, as human-readable lines.
function regressions(base: Baseline, m: Measurement): string[] {
  const bad: string[] = [];
  for (const name of Object.keys(m.crates)) {
    if (!(name in base.crates)) {
      bad.push(`${name}: new crate missing from ${BASELINE_PATH}; add it with: just test-baseline-update`);
    }
  }
  for (const [name, b] of Object.entries(base.crates)) {
    const cur = m.crates[name];
    if (!cur) {
      bad.push(`${name}: in the baseline but no longer in the workspace (just test-baseline-update --allow-decrease "<reason>")`);
      continue;
    }
    if (cur.tests < b.tests) bad.push(`${name}: tests ${cur.tests} < baseline ${b.tests}`);
    if (b.line_coverage_pct !== null) {
      if (!m.coverage_available || cur.line_coverage_pct === null) {
        bad.push(`${name}: baseline has coverage ${b.line_coverage_pct}% but cargo-llvm-cov is not available`);
      } else if (cur.line_coverage_pct < b.line_coverage_pct - COVERAGE_TOLERANCE_PCT) {
        bad.push(`${name}: coverage ${cur.line_coverage_pct}% < baseline ${b.line_coverage_pct}% (tolerance ${COVERAGE_TOLERANCE_PCT})`);
      }
    }
  }
  if (m.console_js_tests < base.console_js_tests) {
    bad.push(`console_js_tests: ${m.console_js_tests} < baseline ${base.console_js_tests}`);
  }
  return bad;
}

async function check() {
  const base = await loadBaseline();
  const m = await measure();
  const bad = regressions(base, m);
  if (m.tests_failed) bad.unshift("cargo test failed; fix the failing tests first");
  if (bad.length > 0) {
    console.error("Test baseline check FAILED:");
    for (const b of bad) console.error("  - " + b);
    Deno.exit(1);
  }
  console.log(`Test baseline check passed (${Object.keys(m.crates).length} crates, ${m.console_js_tests} console JS tests).`);
}

async function update(allowDecrease: string | null) {
  const base = await loadBaseline().catch(() => null);
  const m = await measure();
  if (m.tests_failed) throw new Error("cargo test failed; fix the failing tests first");
  const bad = base ? regressions(base, m) : [];
  const decreases = bad.filter((b) => !b.includes("new crate missing"));
  if (decreases.length > 0 && allowDecrease === null) {
    console.error("Refusing to lower the baseline:");
    for (const b of decreases) console.error("  - " + b);
    console.error('Pass --allow-decrease "<reason>" if the decrease is deliberate.');
    Deno.exit(1);
  }
  const crates: Record<string, Crate> = {};
  for (const name of Object.keys(m.crates).sort()) {
    const cur = m.crates[name];
    const old = base?.crates[name];
    const keep = allowDecrease === null && old;
    crates[name] = {
      tests: keep ? Math.max(old.tests, cur.tests) : cur.tests,
      line_coverage_pct: ratchetCoverage(old?.line_coverage_pct ?? null, cur.line_coverage_pct, !!keep),
    };
  }
  const commit = (await sh("git rev-parse --short HEAD")).stdout.trim();
  const date = new Date().toISOString().slice(0, 10);
  const next: Baseline = {
    measured_at: date,
    commit,
    console_js_tests: allowDecrease === null && base
      ? Math.max(base.console_js_tests, m.console_js_tests)
      : m.console_js_tests,
    crates,
  };
  const history = base?.allowed_decreases ?? [];
  if (allowDecrease !== null && decreases.length > 0) {
    history.push({ date, commit, reason: allowDecrease });
  }
  if (history.length > 0) next.allowed_decreases = history;
  await Deno.writeTextFile(BASELINE_PATH, JSON.stringify(next, null, 2) + "\n");
  console.log(`Wrote ${BASELINE_PATH} (${Object.keys(crates).length} crates).`);
}

// With a ratchet: never below the old value, and noise within the tolerance
// keeps the old value. Without (allowed decrease): the measurement.
function ratchetCoverage(old: number | null, cur: number | null, ratchet: boolean): number | null {
  if (cur === null) return ratchet ? old : null;
  if (!ratchet || old === null) return cur;
  return cur > old ? cur : old;
}

const [mode, ...rest] = Deno.args;
try {
  if (mode === "check") {
    await check();
  } else if (mode === "update") {
    let reason: string | null = null;
    const i = rest.indexOf("--allow-decrease");
    if (i >= 0) {
      reason = rest[i + 1] ?? "";
      if (reason.trim() === "" || reason.startsWith("--")) {
        throw new Error('--allow-decrease needs a reason: --allow-decrease "<why>"');
      }
    }
    await update(reason);
  } else {
    throw new Error("usage: test-baseline.ts check | update [--allow-decrease \"<reason>\"]");
  }
} catch (e) {
  console.error(e instanceof Error ? e.message : String(e));
  Deno.exit(1);
}

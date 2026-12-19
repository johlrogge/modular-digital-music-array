// Test baseline: measure per-crate test counts and line coverage, compare coverage
// to quality/test-baseline.json (test counts are informational and never fail), and
// ratchet the baseline.
//
// Usage (via just; see quality/README.md):
//   deno run --allow-run --allow-read --allow-write --allow-env scripts/ci/test-baseline.ts check
//   deno run --allow-run --allow-read --allow-write --allow-env scripts/ci/test-baseline.ts update [--coverage-from <file>] [--allow-decrease "<reason>"]
//
// Coverage is a high-water mark per crate (baseline-merge.ts): the baseline holds the
// best coverage CI ever measured, and it only rises. `check` fails a crate more than
// COVERAGE_SLACK_PCT (0.3 points) below its best, passes it with a warning within
// that, and notes a crate above it. Warnings are GitHub annotations under GitHub
// Actions (GITHUB_ACTIONS=true), plain lines otherwise, plus a summary line.
//
// The slack is not for noise: coverage must be deterministic. A crate whose coverage
// changes between runs of the same commit is a bug to fix (see the mdma-usb fix in
// 0.65.0), never something to absorb by widening the slack.
//
// Coverage marks come only from CI's measurement: `check` writes
// target/test-baseline-measured.json (uploaded as a CI artifact), and
// `update --coverage-from <that file>` raises each mark it beats. Without the flag,
// update leaves coverage alone and skips the instrumented run.
//
// Uses only tools already in the CI devenv shell (deno, cargo, git, sh, just), plus
// cargo-llvm-cov for coverage. The tests run once, instrumented (show-env flow),
// so a single run yields both counts and coverage; doc tests run but are not
// instrumented (that needs nightly). The run includes the cucumber (acceptance)
// tests (mdma-bdd): they spawn the `mdma` binary next to their test binary, and cargo
// builds mdma-cli's bin for its integration tests, so they drive the instrumented
// `mdma` and their coverage counts. CI runs them nowhere else.
//
// Without cargo-llvm-cov the script fails when CI is set; locally it warns and checks
// test counts only (crates with a numeric baseline coverage then fail with a clear message).

import {
  annotation,
  type Baseline,
  compare,
  coverageSummary,
  type Crate,
  mergeBaseline,
  nextCoverageCommit,
} from "./baseline-merge.ts";
import { failureLines } from "./failure-lines.ts";
import { sweepCurrentRoot } from "./socket-sweep.ts";
import { type CheckFindings, fatalFindings, leakFindings } from "./tmp-leaks.ts";

const BASELINE_PATH = "quality/test-baseline.json";
const MEASURED_PATH = "target/test-baseline-measured.json";
const RUN_LOG = "target/test-baseline-run.log";
const PROFILE = ["polylith", "cargo", "--profile", "dev"];

interface Measurement {
  crates: Record<string, Crate>;
  console_js_tests: number;
  coverage_available: boolean;
  tests_failed: boolean;
  /** Failed test count per crate, for crates whose test binaries reported failures. */
  failed_crates: Record<string, number>;
  /** Crates whose test binary ended without a `test result:` line. */
  crashed_crates: string[];
}

const root = Deno.cwd();
const IN_CI = (Deno.env.get("CI") ?? "") !== "" && Deno.env.get("CI") !== "false";
// Coverage findings become annotations on the run (workflow commands) under GitHub Actions.
const IN_GITHUB_ACTIONS = Deno.env.get("GITHUB_ACTIONS") === "true";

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

// Runs `fn` with TMPDIR pointing at a fresh private dir (inherited by every test
// process it starts) and returns what the tests left in it as leak findings (#209).
// The dir is under /tmp and short: tests put unix sockets in their temp dirs, and a
// socket path is limited to about 107 bytes (a TMPDIR under target/ is too long).
// Always removed afterwards.
async function withScratchTmp<T>(fn: () => Promise<T>): Promise<{ value: T; leaks: string[] }> {
  // Sweep the real test-socket root of dead runs first (ADR-056): the tests below put theirs
  // under the scratch TMPDIR, which is removed whole afterwards.
  await sweepCurrentRoot();
  // /tmp/mdma-tl.XXXXXX: 6 random chars, as short as it gets (Deno.makeTempDir adds 16).
  const chars = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
  let scratch = "";
  for (;;) {
    const suffix = Array.from(crypto.getRandomValues(new Uint8Array(6)), (b) => chars[b % chars.length]).join("");
    scratch = `/tmp/mdma-tl.${suffix}`;
    try {
      await Deno.mkdir(scratch, { mode: 0o700 });
      break;
    } catch (e) {
      if (!(e instanceof Deno.errors.AlreadyExists)) throw e;
    }
  }
  const previous = Deno.env.get("TMPDIR");
  Deno.env.set("TMPDIR", scratch);
  console.log(`Running tests with TMPDIR=${scratch}`);
  try {
    const value = await fn();
    const entries: string[] = [];
    let total = 0;
    const walk = async (dir: string, rel: string, depth: number) => {
      for await (const e of Deno.readDir(dir)) {
        total++;
        const path = rel === "" ? e.name : `${rel}/${e.name}`;
        if (depth <= 2) entries.push(path);
        if (e.isDirectory) await walk(`${dir}/${e.name}`, path, depth + 1);
      }
    };
    await walk(scratch, "", 1);
    return { value, leaks: leakFindings(entries, total) };
  } finally {
    if (previous === undefined) Deno.env.delete("TMPDIR");
    else Deno.env.set("TMPDIR", previous);
    await Deno.remove(scratch, { recursive: true }).catch(() => {});
  }
}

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
    // Brute force: llvm-cov clean / cargo clean -p miss stale test binaries under the
    // polylith-generated manifest, and llvm-cov then maps fresh profraw to stale objects.
    await Deno.remove(COV_TARGET_DIR, { recursive: true }).catch((e) => {
      if (!(e instanceof Deno.errors.NotFound)) throw e;
    });
    const stale: string[] = [];
    try {
      for await (const e of Deno.readDir(COV_TARGET_DIR)) {
        if (e.isFile && e.name.endsWith(".profraw")) stale.push(e.name);
      }
    } catch (e) {
      if (!(e instanceof Deno.errors.NotFound)) throw e;
    }
    if (stale.length > 0) {
      throw new Error(
        `removing the coverage dir left ${stale.length} .profraw file(s) in ${COV_TARGET_DIR}; ` +
          "coverage would merge stale data and not be deterministic",
      );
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
  let currentRunning = "";
  const unattributed: string[] = [];
  const failedCrates: Record<string, number> = {};
  const crashedCrates: string[] = [];
  const failureReport: string[] = [];
  let section: string[] = [];
  // A binary that never printed `test result:` crashed (abort, SIGSEGV, stack overflow,
  // harness panic): without this it would be hidden.
  const recordCrash = () => {
    if (current === null) return;
    crashedCrates.push(current);
    failureReport.push(
      currentRunning,
      "(no test result: the test binary crashed)",
      ...section.slice(-20),
      "",
    );
    current = null;
  };
  for (const line of run.stdout.split("\n")) {
    let m = line.match(/^\s*Running .*\(([^)]+)\)\s*$/);
    if (m) {
      recordCrash();
      current = exeToPkg[basename(m[1])] ?? null;
      currentRunning = line.trim();
      section = [];
      if (!current) unattributed.push(line.trim());
      continue;
    }
    section.push(line);
    m = line.match(/^test result: FAILED\. (\d+) passed; (\d+) failed/);
    if (m && current) {
      // The failed tests ran: count them, so a failure never reads as missing tests.
      crates[current].tests += Number(m[1]) + Number(m[2]);
      failedCrates[current] = (failedCrates[current] ?? 0) + Number(m[2]);
      failureReport.push(currentRunning, ...failureLines(section), "");
      current = null;
      continue;
    }
    m = line.match(/^\s*Doc-tests (\S+)/);
    if (m) {
      recordCrash();
      current = libToPkg[m[1]] ?? null;
      currentRunning = line.trim();
      section = [];
      if (!current) unattributed.push(line.trim());
      continue;
    }
    // A `harness = false` cucumber binary prints no `test result:` line; its summary
    // line ("58 scenarios (58 passed)") shows it ran to the end, so it did not crash.
    m = line.match(/^\d+ scenarios? \((.*)\)\s*$/);
    if (m && current) {
      const failed = m[1].match(/(\d+) failed/);
      if (failed) {
        failedCrates[current] = (failedCrates[current] ?? 0) + Number(failed[1]);
        failureReport.push(currentRunning, ...failureLines(section), "");
      }
      current = null;
      continue;
    }
    m = line.match(/^test result: \w+\. (\d+) passed/);
    if (m && current) {
      crates[current].tests += Number(m[1]);
      current = null;
    }
  }
  recordCrash(); // the last binary
  if (run.code !== 0) {
    await Deno.mkdir("target", { recursive: true });
    await Deno.writeTextFile(RUN_LOG, run.stdout);
  }
  if (unattributed.length > 0) {
    throw new Error("could not attribute test binaries to a crate:\n  " + unattributed.join("\n  "));
  }
  if (run.code !== 0) {
    if (failureReport.length > 0) {
      console.error(failureReport.join("\n"));
    } else {
      // Nothing parsed as a failed or crashed binary (a build error): show the tail.
      console.error(run.stdout.split("\n").slice(-60).join("\n"));
    }
    // cargo's own closing summary of the failed targets.
    const closing = run.stdout.split("\n");
    const at = closing.findIndex((l) => /^error: \d+ targets? failed:/.test(l));
    if (at >= 0) console.error(closing.slice(at).join("\n").trimEnd());
    console.error(`(full test output: ${RUN_LOG})`);
  }
  return { crates, pkgDirs, testsFailed: run.code !== 0, failedCrates, crashedCrates };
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
  // The recipe is the one definition of how the console's Deno tests run (config with sloppy imports,
  // permissions, plugin tests); types are checked by `just console-js-check`.
  const r = await new Deno.Command("just", {
    args: ["console-js-test"],
    env: { NO_COLOR: "1" },
    stdout: "piped",
    stderr: "piped",
  }).output();
  const text = new TextDecoder().decode(r.stdout) + new TextDecoder().decode(r.stderr);
  const m = text.match(/(?:ok|FAILED) \| (\d+) passed/);
  if (!m) throw new Error("could not read the deno test summary:\n" + text);
  return Number(m[1]);
}

async function measure(wantCoverage: boolean): Promise<Measurement> {
  if (!wantCoverage) {
    const { crates, testsFailed, failedCrates, crashedCrates } = await measureTests(false);
    return {
      crates,
      console_js_tests: await measureConsoleJs(),
      coverage_available: false,
      tests_failed: testsFailed,
      failed_crates: failedCrates,
      crashed_crates: crashedCrates,
    };
  }
  const coverage_available = await llvmCovAvailable();
  if (!coverage_available) {
    if (IN_CI) {
      throw new Error(
        "cargo-llvm-cov is not available in CI; the devenv shell must provide it (nix/ci-base.nix)",
      );
    }
    console.warn("warning: cargo-llvm-cov not available; measuring test counts only");
  }
  const { crates, pkgDirs, testsFailed, failedCrates, crashedCrates } = await measureTests(
    coverage_available,
  );
  if (coverage_available) await measureCoverage(crates, pkgDirs);
  const console_js_tests = await measureConsoleJs();
  return {
    crates,
    console_js_tests,
    coverage_available,
    tests_failed: testsFailed,
    failed_crates: failedCrates,
    crashed_crates: crashedCrates,
  };
}

// Full HEAD hash; fails clearly when git cannot produce one.
async function headCommit(): Promise<string> {
  const r = await sh("git rev-parse HEAD");
  const h = r.stdout.trim();
  if (r.code !== 0 || !/^[0-9a-f]{40}$/.test(h)) {
    throw new Error(`git rev-parse HEAD failed (exit ${r.code}): ${r.stderr.trim()}`);
  }
  return h;
}

async function loadBaseline(): Promise<Baseline> {
  try {
    return JSON.parse(await Deno.readTextFile(BASELINE_PATH));
  } catch {
    throw new Error(`cannot read ${BASELINE_PATH}; see quality/README.md`);
  }
}

// Every way the measurement falls below the baseline, as human-readable lines,
// split into missing-crate findings (always fatal), coverage findings (fatal only
// in CI) and info findings (lower test counts; never fatal).
function regressions(base: Baseline, m: Measurement, leaks: string[]): CheckFindings {
  const missing: string[] = [];
  const coverage: string[] = [];
  for (const name of Object.keys(m.crates)) {
    if (!(name in base.crates)) {
      missing.push(`${name}: new crate missing from ${BASELINE_PATH}; add it with: just test-baseline-update`);
    }
  }
  for (const [name, b] of Object.entries(base.crates)) {
    const cur = m.crates[name];
    if (cur && b.line_coverage_pct !== null && (!m.coverage_available || cur.line_coverage_pct === null)) {
      coverage.push(`${name}: baseline has coverage ${b.line_coverage_pct}% but cargo-llvm-cov is not available`);
    }
  }
  const found = compare(base, m, m.coverage_available);
  return {
    ...found,
    missing: [...missing, ...found.missing],
    coverage: [...coverage, ...found.coverage],
    leaks,
  };
}

async function check() {
  // target/ is restored from actions/cache: never let an old file pass as this run's.
  try {
    await Deno.remove(MEASURED_PATH);
  } catch (e) {
    if (!(e instanceof Deno.errors.NotFound)) throw e;
  }
  const base = await loadBaseline();
  const { value: m, leaks } = await withScratchTmp(() => measure(true));
  // Written before comparing so CI can upload it even when the check fails.
  // This is the only source of coverage for `update --coverage-from`.
  const commit = await headCommit();
  await Deno.mkdir("target", { recursive: true });
  await Deno.writeTextFile(
    MEASURED_PATH,
    JSON.stringify(
      {
        commit,
        ci: IN_CI,
        tests_failed: m.tests_failed,
        coverage_available: m.coverage_available,
        console_js_tests: m.console_js_tests,
        crates: m.crates,
      },
      null,
      2,
    ) + "\n",
  );
  const found = regressions(base, m, leaks);
  // CI's measurement is the reference for coverage; laptop numbers differ slightly.
  const bad = fatalFindings(found, IN_CI);
  for (const i of found.info) console.log("info: " + i);
  // Coverage more than the slack below its best fails in CI; locally it only warns
  // (CI is the reference). Within the slack it warns everywhere.
  for (const c of found.coverage) {
    console.log(annotation(IN_CI ? "error" : "warning", c, IN_GITHUB_ACTIONS));
  }
  for (const w of found.warnings) console.log(annotation("warning", w, IN_GITHUB_ACTIONS));
  for (const g of found.gains) console.log(annotation("notice", g, IN_GITHUB_ACTIONS));
  if (m.coverage_available) console.log(coverageSummary(found));
  if (m.tests_failed) {
    const failed = Object.entries(m.failed_crates).map(([crate, n]) => `${crate}: ${n} failed`);
    const crashed = m.crashed_crates.map((crate) => `${crate}: test binary crashed`);
    bad.unshift("cargo test failed; fix the failing tests first", ...failed, ...crashed);
  }
  if (bad.length > 0) {
    console.error("Test baseline check FAILED:");
    for (const b of bad) console.error("  - " + b);
    Deno.exit(1);
  }
  console.log(`Test baseline check passed (${Object.keys(m.crates).length} crates, ${m.console_js_tests} console JS tests).`);
}

// Standalone leak check (just test-tmp-leaks): uninstrumented test run, same check as `check`.
async function tmpLeaks() {
  const { value: m, leaks } = await withScratchTmp(() => measure(false));
  if (m.tests_failed) throw new Error("cargo test failed; fix the failing tests first");
  if (leaks.length > 0) {
    console.error("Temp-file leak check FAILED:");
    for (const l of leaks) console.error("  - " + l);
    Deno.exit(1);
  }
  console.log("OK: tests left nothing in TMPDIR");
}

// Test counts are recorded as measured (information only); coverage only ever comes
// from CI's measured file (--coverage-from), so the slow instrumented run is skipped.
async function loadCoverageFile(
  file: string,
  allowLocal: boolean,
): Promise<{ crates: Record<string, { line_coverage_pct: number | null }>; commit: string }> {
  let j;
  try {
    j = JSON.parse(await Deno.readTextFile(file));
  } catch (e) {
    throw new Error(`cannot read coverage file ${file}: ${e}`);
  }
  if (!j.crates) throw new Error(`${file} has no "crates" map`);
  const refuse: string[] = [];
  if (j.ci !== true && !allowLocal) {
    refuse.push("it was not measured in CI (ci is not true); --allow-local-coverage overrides this");
  }
  if (j.tests_failed === true) refuse.push("its measurement had failing tests");
  if (j.coverage_available !== true) refuse.push("coverage was not available when it was measured");
  const head = await headCommit();
  if (typeof j.commit !== "string" || !/^[0-9a-f]{40}$/.test(j.commit)) {
    refuse.push("its commit is missing or not a full 40-hex hash");
  } else {
    console.log(`Coverage file commit: ${j.commit.slice(0, 8)}; HEAD: ${head.slice(0, 8)}`);
    const anc = await sh(`git merge-base --is-ancestor '${j.commit}' HEAD`);
    if (anc.code !== 0) refuse.push(`its commit ${j.commit} is not an ancestor of HEAD (or unknown here)`);
    else if (j.commit !== head) {
      console.warn(`warning: coverage was measured at ${j.commit.slice(0, 8)}, HEAD is ${head.slice(0, 8)}`);
    }
  }
  if (refuse.length > 0) throw new Error(`Refusing ${file}:\n  - ` + refuse.join("\n  - "));
  return { crates: j.crates, commit: j.commit };
}

async function update(allowDecrease: string | null, coverageFile: string | null, allowLocal: boolean) {
  const base = await loadBaseline().catch(() => null);
  const coverage = coverageFile !== null ? await loadCoverageFile(coverageFile, allowLocal) : null;
  const m = await measure(false);
  if (m.tests_failed) throw new Error("cargo test failed; fix the failing tests first");
  const merged = mergeBaseline(base, m.crates, m.console_js_tests, coverage?.crates ?? null);
  const decreases = merged.decreases;
  if (decreases.length > 0 && allowDecrease === null) {
    console.error("Refusing to lower the baseline:");
    for (const b of decreases) console.error("  - " + b);
    console.error('Pass --allow-decrease "<reason>" if the decrease is deliberate.');
    Deno.exit(1);
  }
  // Coverage marks only rise: raised ones are recorded, lower measurements keep the mark.
  for (const r of merged.raised) console.log("raised: " + r);
  for (const b of merged.below) console.log("kept best: " + b);
  const crates = merged.crates;
  const commit = (await sh("git rev-parse --short HEAD")).stdout.trim();
  const date = new Date().toISOString().slice(0, 10);
  const coverageCommit = nextCoverageCommit(base, coverage?.commit ?? null);
  const next: Baseline = {
    measured_at: date,
    commit,
    ...(coverageCommit !== undefined ? { coverage_commit: coverageCommit } : {}),
    console_js_tests: merged.console_js_tests,
    crates,
  };
  const history = [...(base?.allowed_decreases ?? [])];
  if (allowDecrease !== null && decreases.length > 0) {
    history.push({
      date,
      commit,
      ...(coverage ? { coverage_commit: coverageCommit } : {}),
      reason: allowDecrease,
    });
  }
  if (history.length > 0) next.allowed_decreases = history;
  await Deno.writeTextFile(BASELINE_PATH, JSON.stringify(next, null, 2) + "\n");
  console.log(`Wrote ${BASELINE_PATH} (${Object.keys(crates).length} crates).`);
}

const [mode, ...rest] = Deno.args;
try {
  if (mode === "check") {
    await check();
  } else if (mode === "tmp-leaks") {
    await tmpLeaks();
  } else if (mode === "update") {
    let coverageFile: string | null = null;
    const c = rest.indexOf("--coverage-from");
    if (c >= 0) {
      coverageFile = rest[c + 1] ?? "";
      if (coverageFile === "" || coverageFile.startsWith("--")) {
        throw new Error("--coverage-from needs a file: --coverage-from target/ci-baseline/test-baseline-measured.json");
      }
    }
    const allowLocal = rest.includes("--allow-local-coverage");
    if (allowLocal && coverageFile === null) {
      throw new Error("--allow-local-coverage only makes sense together with --coverage-from <file>");
    }
    let reason: string | null = null;
    const i = rest.indexOf("--allow-decrease");
    if (i >= 0) {
      reason = rest[i + 1] ?? "";
      if (reason.trim() === "" || reason.startsWith("--")) {
        throw new Error('--allow-decrease needs a reason: --allow-decrease "<why>"');
      }
    }
    await update(reason, coverageFile, allowLocal);
  } else {
    throw new Error(
      "usage: test-baseline.ts check | tmp-leaks | update [--coverage-from <file> [--allow-local-coverage]] [--allow-decrease \"<reason>\"]",
    );
  }
} catch (e) {
  console.error(e instanceof Error ? e.message : String(e));
  Deno.exit(1);
}

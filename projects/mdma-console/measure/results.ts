// What every console measurement (#274: Up next, the library) says of its samples: the stats, the
// saved result, its table and the comparison of two results. Pure: nothing here talks to a node or
// a browser. Each harness's plan (upnextPlan.ts, libraryPlan.ts) gives its own `Judge`.

/** A frame's budget: a redraw whose p95 is over it is marked. */
export const BUDGET_MS = 16;

/** Samples kept per scenario. */
export const RUNS = 20;

/** Runs before each scenario's samples, discarded: the first ones after a fill warm the browser's caches and JIT. */
export const WARMUPS = 3;

/** One sample as the messages name it: its target, its scenario, and which sample or warm-up of how many. */
export function sampleName(target: string, scenario: string, r: number, warmups: number, runs: number): string {
  const which = r < warmups ? "warm-up " + (r + 1) + " of " + warmups : "sample " + (r - warmups + 1) + " of " + runs;
  return target + " " + scenario + " " + which;
}

/* ------------------------------------------------------------ stats */

export interface Summary {
  n: number;
  median: number;
  p95: number;
  min: number;
  max: number;
}

/** Median (mean of the middle two of an even count) and nearest-rank p95 of `samples`, in their unit. */
export function summarize(samples: number[]): Summary {
  if (!samples.length) throw new Error("no samples");
  const s = samples.slice().sort((a, b) => a - b);
  const mid = s.length >> 1;
  const median = s.length % 2 ? s[mid] : (s[mid - 1] + s[mid]) / 2;
  const p95 = s[Math.ceil(0.95 * s.length) - 1];
  return { n: s.length, median, p95, min: s[0], max: s[s.length - 1] };
}

/* ------------------------------------------------------------ results */

/** The samples of one scenario of one target at one length, in ms. A harness may add fields (the library's `catalogue`). */
export interface Series<T extends string = string, S extends string = string> {
  target: T;
  rows: number;
  scenario: S;
  ms: number[];
}

/** One run of a harness, as saved: what was measured where, and every sample. A harness may add fields. */
export interface Result<Se extends Series = Series> {
  label: string;
  node: string;
  asset: string;
  cpuThrottle: number;
  at: string;
  series: Se[];
}

/** How a harness reads its own series: its targets, the scenarios held to the frame budget, and what a series may add to its line. */
export interface Judge<Se extends Series = Series> {
  /** The targets a result of this harness may name; a series naming another is refused (`unknownTarget` says why). */
  targets: readonly string[];
  unknownTarget: string;
  /** The scenarios whose p95 is held to BUDGET_MS. */
  budgeted: readonly string[];
  /** The scenarios compared only against the budget, never against the other result (no b/a ratio). */
  budgetOnly?: readonly string[];
  /** A word after a series' line (the library's "synthetic"), or "". */
  note?: (s: Se) => string;
  /** What else a series must share to be paired (the library's catalogue: a real series never against a made-up one). */
  pairBy?: (s: Se) => string;
}

const ms = (v: number) => v.toFixed(1);

/** Whether a series is held to the budget and over it at p95. */
export const overBudget = <Se extends Series>(j: Judge<Se>, s: Se): boolean => j.budgeted.includes(s.scenario) && summarize(s.ms).p95 > BUDGET_MS;

/** A series' first columns: its target, length and scenario. */
const where = (s: Series) => [s.target.padEnd(12), String(s.rows).padStart(6), s.scenario.padEnd(14)].join("  ");

const noted = <Se extends Series>(j: Judge<Se>, s: Se) => {
  const n = j.note ? j.note(s) : "";
  return n ? "  " + n : "";
};

/** The result as a table: one line per target, length and scenario, median and p95 in ms; a series over budget is marked. */
export function table<Se extends Series>(j: Judge<Se>, r: Result<Se>): string {
  const head = r.label + " (" + r.node + ", asset " + r.asset + ", cpu x" + r.cpuThrottle + ", " + r.at + ")";
  const lines = r.series.map((s) => {
    const m = summarize(s.ms);
    return [where(s), ms(m.median).padStart(8), ms(m.p95).padStart(8), overBudget(j, s) ? "  over " + BUDGET_MS + " ms" : ""].join("  ") + noted(j, s);
  });
  return [head, "target          rows  scenario          median      p95", ...lines].join("\n");
}

/** A result whose every series names one of the harness's targets, or a throw saying why it compares with nothing. */
function targeted<Se extends Series>(j: Judge<Se>, r: Result<Se>): Result<Se> {
  if (r.series.some((s) => !j.targets.includes(s.target))) throw new Error(r.label + ": " + j.unknownTarget);
  return r;
}

/**
 * Two results side by side, `a` (today's rows) against `b` (the candidate): median and p95 of each,
 * and b's p95 over a's, a series only against the same target, length and scenario (and `pairBy`). A budget-only
 * scenario gets no ratio, only the budget's mark. Series only one of them has are listed as
 * missing, never dropped.
 */
export function compare<Se extends Series>(j: Judge<Se>, a: Result<Se>, b: Result<Se>): string {
  targeted(j, a);
  targeted(j, b);
  const key = (s: Se) => s.target + " " + s.rows + " " + s.scenario + (j.pairBy ? " " + j.pairBy(s) : "");
  const bs = new Map(b.series.map((s) => [key(s), s]));
  const seen = new Set<string>();
  const lines: string[] = [];
  const cell = (s: Se | undefined) => (s ? ms(summarize(s.ms).median).padStart(8) + ms(summarize(s.ms).p95).padStart(8) : "     missing    ");
  const row = (s: Se, x: Se | undefined, y: Se | undefined) => {
    const only = j.budgetOnly?.includes(s.scenario) ?? false;
    const ratio = only ? "budget" : x && y ? (summarize(y.ms).p95 / summarize(x.ms).p95).toFixed(2) + "x" : "";
    const flag = (x && overBudget(j, x)) || (y && overBudget(j, y)) ? "  over " + BUDGET_MS + " ms" : "";
    lines.push([where(s), cell(x), cell(y), ratio.padStart(7)].join("  ") + flag + noted(j, s));
  };
  for (const s of a.series) {
    seen.add(key(s));
    row(s, s, bs.get(key(s)));
  }
  for (const s of b.series) if (!seen.has(key(s))) row(s, undefined, s);
  return [
    "a: " + a.label + " (asset " + a.asset + ", cpu x" + a.cpuThrottle + ")",
    "b: " + b.label + " (asset " + b.asset + ", cpu x" + b.cpuThrottle + ")",
    "target          rows  scenario        a median   a p95  b median   b p95  b/a p95",
    ...lines,
  ].join("\n");
}

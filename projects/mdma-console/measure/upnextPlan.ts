// The pure half of the Up next redraw measurement (#274, "Measure on stage2"): which queues the
// harness installs, in which order, how it puts the node's queue back, and what the samples say.
// upnext.ts drives a browser with it; nothing here talks to a node or a browser.

/** A queue entry as the console's API speaks it: the track's hash. */
export type Hash = string;

/** A queue the harness asks the node to install, through POST /api/queue/edit: `next` if the node still holds `expect`. */
export interface Edit {
  expect: Hash[];
  next: Hash[];
}

/** What GET /api/player says, as far as the measurement cares. */
export interface PlayerAnswer {
  state: string;
  queue: Hash[];
  preview?: unknown;
}

/** The scenarios, in the order each queue length runs them. */
export const SCENARIOS = ["first-draw", "no-change", "one-row", "alt-move"] as const;
export type Scenario = (typeof SCENARIOS)[number];

/** The redraws: the scenarios whose p95 decides whether utsikt's `memo` is needed. A first draw is not one. */
export const REDRAWS: readonly Scenario[] = ["no-change", "one-row", "alt-move"];

/** A frame's budget: a redraw whose p95 is over it asks for `memo`. */
export const BUDGET_MS = 16;

export const RUNS = 20;

/** The queue lengths: 60, the library's count, 1,000 and 10,000, shortest first, each once. */
export function lengths(libraryCount: number): number[] {
  const all = [60, 1000, 10000, ...(libraryCount > 0 ? [libraryCount] : [])];
  return [...new Set(all)].sort((a, b) => a - b);
}

/** A queue of `n` entries from the catalogue's hashes, in catalogue order, starting over when they run out (a queue may hold a track twice). */
export function fill(catalogue: Hash[], n: number): Hash[] {
  if (!catalogue.length) throw new Error("the catalogue is empty: nothing to fill Up next with");
  return Array.from({ length: n }, (_, i) => catalogue[i % catalogue.length]);
}

/**
 * The one-row changes from `base`: the second row (index 1) becomes `other`, then goes back, and
 * so on, `runs` times. Each edit expects the queue the one before left.
 */
export function oneRowEdits(base: Hash[], other: Hash, runs: number): Edit[] {
  if (base.length < 2) throw new Error("a one-row change needs two rows");
  if (base[1] === other) throw new Error("the changed row must differ from the row it replaces");
  const changed = base.slice();
  changed[1] = other;
  return Array.from({ length: runs }, (_, r) => (r % 2 === 0 ? { expect: base, next: changed } : { expect: changed, next: base }));
}

/** A catalogue hash that differs from `hash`, for the one-row change. */
export function otherThan(catalogue: Hash[], hash: Hash): Hash {
  const other = catalogue.find((h) => h !== hash);
  if (other === undefined) throw new Error("the catalogue needs two distinct tracks");
  return other;
}

/** One Alt-move: the key pressed on the row at `at`, and the queue it must leave. */
export interface AltMove {
  at: number;
  key: "ArrowUp" | "ArrowDown";
  expect: Hash[];
  next: Hash[];
}

/**
 * The Alt-moves from `base`: Alt+Up on the second row (it becomes the first), then Alt+Down on
 * the first (it goes back), and so on. The top rows are drawn whatever the list draws of a long queue.
 */
export function altMoves(base: Hash[], runs: number): AltMove[] {
  if (base.length < 2) throw new Error("an Alt-move needs two rows");
  const swapped = [base[1], base[0], ...base.slice(2)];
  return Array.from({ length: runs }, (_, r) =>
    r % 2 === 0 ? { at: 1, key: "ArrowUp", expect: base, next: swapped } : { at: 0, key: "ArrowDown", expect: swapped, next: base },
  );
}

/**
 * Why the harness must not start on this node, or [] when it may. While a track plays the node
 * moves through Up next by itself (it would play the harness's tracks); a preview goes back to a
 * track. A queued hash the catalogue lacks could not be put back (the node resolves every hash of
 * an edit), so the queue could not be restored exactly.
 */
export function refusals(player: PlayerAnswer, catalogue: Hash[]): string[] {
  const known = new Set(catalogue);
  const why: string[] = [];
  if (player.state === "playing") why.push("a track is playing: pause or stop it first (the node would advance through the measured queue)");
  if (player.preview != null) why.push("a preview is running: end it first");
  const unknown = [...new Set(player.queue.filter((h) => !known.has(h)))];
  if (unknown.length) why.push("Up next holds " + unknown.length + " track(s) the catalogue lacks, which could not be put back: " + unknown.slice(0, 3).join(", "));
  if (new Set(catalogue).size < 2) why.push("the catalogue needs two distinct tracks");
  return why;
}

/** The edit that puts the saved queue back, from the queue the harness last installed. */
export const restoreEdit = (saved: Hash[], last: Hash[]): Edit => ({ expect: last, next: saved });

export const sameQueue = (a: Hash[], b: Hash[]): boolean => a.length === b.length && a.every((h, i) => h === b[i]);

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

/** The samples of one scenario at one queue length, in ms. */
export interface Series {
  rows: number;
  scenario: Scenario;
  ms: number[];
}

/** One run of the harness, as saved: what was measured where, and every sample. */
export interface Result {
  label: string;
  node: string;
  asset: string;
  cpuThrottle: number;
  at: string;
  series: Series[];
}

const ms = (v: number) => v.toFixed(1);

/** Whether a series is a redraw over the budget at p95. */
export const overBudget = (s: Series): boolean => REDRAWS.includes(s.scenario) && summarize(s.ms).p95 > BUDGET_MS;

/** The result as a table: one line per queue length and scenario, median and p95 in ms; a redraw over budget is marked. */
export function table(r: Result): string {
  const head = r.label + " (" + r.node + ", asset " + r.asset + ", cpu x" + r.cpuThrottle + ", " + r.at + ")";
  const lines = r.series.map((s) => {
    const m = summarize(s.ms);
    return [String(s.rows).padStart(6), s.scenario.padEnd(10), ms(m.median).padStart(8), ms(m.p95).padStart(8), overBudget(s) ? "  over " + BUDGET_MS + " ms" : ""].join("  ");
  });
  return [head, "  rows  scenario      median      p95", ...lines].join("\n");
}

/**
 * Two results side by side, `a` (today's rows) against `b` (the candidate): median and p95 of each,
 * and b's p95 over a's. Series only one of them has are listed as missing, never dropped.
 */
export function compare(a: Result, b: Result): string {
  const key = (s: Series) => s.rows + " " + s.scenario;
  const bs = new Map(b.series.map((s) => [key(s), s]));
  const seen = new Set<string>();
  const lines: string[] = [];
  const cell = (s: Series | undefined) => (s ? ms(summarize(s.ms).median).padStart(8) + ms(summarize(s.ms).p95).padStart(8) : "     missing    ");
  const row = (rows: number, scenario: string, x: Series | undefined, y: Series | undefined) => {
    const ratio = x && y ? (summarize(y.ms).p95 / summarize(x.ms).p95).toFixed(2) + "x" : "";
    const flag = (x && overBudget(x)) || (y && overBudget(y)) ? "  over " + BUDGET_MS + " ms" : "";
    lines.push([String(rows).padStart(6), scenario.padEnd(10), cell(x), cell(y), ratio.padStart(7)].join("  ") + flag);
  };
  for (const s of a.series) {
    seen.add(key(s));
    row(s.rows, s.scenario, s, bs.get(key(s)));
  }
  for (const s of b.series) if (!seen.has(key(s))) row(s.rows, s.scenario, undefined, s);
  return [
    "a: " + a.label + " (asset " + a.asset + ", cpu x" + a.cpuThrottle + ")",
    "b: " + b.label + " (asset " + b.asset + ", cpu x" + b.cpuThrottle + ")",
    "  rows  scenario    a median   a p95  b median   b p95  b/a p95",
    ...lines,
  ].join("\n");
}

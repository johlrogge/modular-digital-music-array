// The pure half of the Up next redraw measurement (#274, "Measure on stage2"): which queues the
// harness installs, in which order, how it puts the node's queue back, and what the samples say.
// run.ts runs a measurement with it; nothing here talks to a node or a browser.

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

/**
 * What a sample measures the drawing of. `panel`: the full player's Up next panel (upNext.ts, on
 * utsikt), the player open on a route that draws no queue. `closed-panel`: the same panel with the
 * player closed, on that route: it still redraws on every event (queue.js syncPanels), hidden.
 * `view`: what a user on `#/queue` gets: the queue view (queue.js's DOM track list until S2) and,
 * in the same frames, the closed player's panel redrawing beside it; its samples watch the view's
 * region, and their time holds both. `closed-panel` beside `view` says how much of it is the panel.
 * A comparison pairs a target only with the same target.
 */
export const TARGETS = ["panel", "closed-panel", "view"] as const;
export type Target = (typeof TARGETS)[number];

/**
 * Where a target is measured: the route, the element whose DOM its samples watch, the element that
 * holds its Up next rows, the full player open or closed, whether the watched element is shown there
 * (probe.ts isShown: a closed player's is not), and whether the queue view is drawn there.
 */
export interface Place {
  route: string;
  region: string;
  /**
   * The rows the probe reads (the drawn rows, the first row, the row an Alt-move focuses): Up next's
   * own list. The view's region holds Recently played below it too, track rows with their own data-at.
   */
  rows: string;
  player: "open" | "closed";
  shown: boolean;
  queueView: boolean;
}

/** How a target is measured: where, its scenarios, the ones that may draw no change, and why a scenario does not apply. */
export interface TargetPlan {
  /** What the messages call it. */
  name: string;
  /** Where the page is while it is measured (probe.ts `show`). */
  place: Place;
  scenarios: readonly Scenario[];
  /**
   * The scenarios whose sample may leave the target's DOM as it was: a no-change redraw of utsikt's
   * panel reconciles to the same nodes. Such a sample still needs a frame callback to have run in it
   * (utsikt's draw), or nothing shows that the redraw ran. A sample of any other that changes nothing
   * in its target fails the run.
   */
  mayStayUnchanged: readonly Scenario[];
  /** The scenarios it leaves out, each with why: said in the log, never faked. */
  notApplicable: Partial<Record<Scenario, string>>;
}

const PANEL_MOUNTED_ONCE = "the panel is mounted once, when the page loads (queue.js mountPanels); no route or click draws it anew, and opening the player only shows it";

export const PLANS: Record<Target, TargetPlan> = {
  panel: {
    name: "the full player's Up next panel",
    // A route that draws no queue: the profile on stage2 (#274) measured the panel there.
    place: { route: "#/settings", region: "#player [data-queue]", rows: "#player [data-queue]", player: "open", shown: true, queueView: false },
    scenarios: ["no-change", "one-row", "alt-move"],
    mayStayUnchanged: ["no-change"],
    notApplicable: { "first-draw": PANEL_MOUNTED_ONCE },
  },
  "closed-panel": {
    name: "the closed player's Up next panel",
    place: { route: "#/settings", region: "#player [data-queue]", rows: "#player [data-queue]", player: "closed", shown: false, queueView: false },
    scenarios: ["no-change", "one-row"],
    mayStayUnchanged: ["no-change"],
    notApplicable: {
      "first-draw": PANEL_MOUNTED_ONCE,
      "alt-move": "a closed player's rows are hidden: none can take the focus, so no key reaches one",
    },
  },
  view: {
    name: "the Up next view (with the closed player's panel redrawing beside it)",
    // The route's whole root: a first draw replaces what is in it. Its samples' time also holds the
    // closed panel's redraw, which runs in the same frames: a user on #/queue pays for both.
    place: { route: "#/queue", region: "#view", rows: "#view .qview", player: "closed", shown: true, queueView: true },
    scenarios: SCENARIOS,
    // The view is on utsikt since S2 (#274): its no-change redraw reconciles to the same nodes, as the
    // panels' does, so it may change nothing; its edits and first draw still must change it.
    mayStayUnchanged: ["no-change"],
    notApplicable: {},
  },
};

/** Each target's place, as the probe takes it (it runs in the page, without this module). */
export const places = (): Record<Target, Place> => Object.fromEntries(TARGETS.map((t) => [t, PLANS[t].place])) as Record<Target, Place>;

/** One sample as the messages name it: its target, its scenario, and which sample or warm-up of how many. */
export function sampleName(target: Target, scenario: Scenario, r: number, warmups: number, runs: number): string {
  const which = r < warmups ? "warm-up " + (r + 1) + " of " + warmups : "sample " + (r - warmups + 1) + " of " + runs;
  return target + " " + scenario + " " + which;
}

/** The redraws: the scenarios whose p95 decides whether utsikt's `memo` is needed. A first draw is not one. */
export const REDRAWS: readonly Scenario[] = ["no-change", "one-row", "alt-move"];

/** A frame's budget: a redraw whose p95 is over it asks for `memo`. */
export const BUDGET_MS = 16;

export const RUNS = 20;

/** Runs before each scenario's samples, discarded: the first ones after a fill warm the browser's caches and JIT. */
export const WARMUPS = 3;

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

/** A row a target draws: its index in Up next (`data-at`) and its track (`data-mid`). */
export interface DrawnRow {
  at: number;
  hash: Hash;
}

/**
 * The row the one-row change edits, and the hash it gets: a row `name` draws (`drawn`, read from the
 * page once the fill is drawn), so the change is one a user sees. The panel and the view draw a
 * window of Up next, not all of it: a row past it changes nothing there and is no sample.
 *
 * Keys are `hash#nth` over the whole queue, so the edit re-keys every later copy of the row's track
 * and of the one it gets. Neither has a copy among the rows drawn after it, so of the drawn rows only
 * the edited one changes; copies past the window may re-key, which nothing draws. The first such row
 * from the second drawn row on, with a track the window does not hold when there is one. A throw
 * naming the target when no drawn row can take it, when fewer than two are drawn, or when a drawn
 * row is not the fill's.
 */
export function oneRowTarget(base: Hash[], drawn: DrawnRow[], catalogue: Hash[], name: string): { at: number; other: Hash } {
  const rows = drawn.slice().sort((a, b) => a.at - b.at);
  for (const r of rows) {
    if (base[r.at] !== r.hash) throw new Error(name + " draws " + r.hash + " at row " + r.at + ", where the fill holds " + (base[r.at] ?? "nothing"));
  }
  if (rows.length < 2) throw new Error(name + " draws " + rows.length + " row" + (rows.length === 1 ? "" : "s") + ": a one-row change needs two");
  const tracks = [...new Set(catalogue)];
  const inWindow = new Set(rows.map((r) => r.hash));
  for (let i = 1; i < rows.length; i++) {
    const { at, hash } = rows[i];
    const after = new Set(rows.slice(i + 1).map((r) => r.hash));
    if (after.has(hash)) continue;
    const fits = tracks.filter((h) => h !== hash && !after.has(h));
    const other = fits.find((h) => !inWindow.has(h)) ?? fits[0];
    if (other !== undefined) return { at, other };
  }
  throw new Error(
    "no row " + name + " draws can take a one-row change that re-keys no other drawn row: every one from the second has a copy of its track drawn after it, or no other track lacks one",
  );
}

/** The one-row changes from `base`: row `at` becomes `other`, then goes back, and so on. Each edit expects the queue the one before left. */
export function oneRowEdits(base: Hash[], at: number, other: Hash, runs: number): Edit[] {
  if (base[at] === other) throw new Error("the changed row must differ from the row it replaces");
  const changed = base.slice();
  changed[at] = other;
  return Array.from({ length: runs }, (_, r) => (r % 2 === 0 ? { expect: base, next: changed } : { expect: changed, next: base }));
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
 * Two equal top rows would swap into the same queue, an edit that changes nothing and draws nothing.
 */
export function altMoves(base: Hash[], runs: number): AltMove[] {
  if (base.length < 2) throw new Error("an Alt-move needs two rows");
  if (base[0] === base[1]) throw new Error("an Alt-move needs two different top rows: swapping equal ones changes nothing");
  const swapped = [base[1], base[0], ...base.slice(2)];
  return Array.from({ length: runs }, (_, r) =>
    r % 2 === 0 ? { at: 1, key: "ArrowUp", expect: base, next: swapped } : { at: 0, key: "ArrowDown", expect: swapped, next: base },
  );
}

/**
 * Why the node must not be measured as its player stands, or []: while a track plays the node moves
 * through Up next by itself (it would play the harness's tracks); a preview goes back to a track.
 * Checked before the start and again before each queue length.
 */
export function playbackRefusals(player: PlayerAnswer): string[] {
  const why: string[] = [];
  if (player.state === "playing") why.push("a track is playing: pause or stop it first (the node would advance through the measured queue)");
  if (player.preview != null) why.push("a preview is running: end it first");
  return why;
}

/**
 * Why the harness must not start on this node, or [] when it may: the player's refusals, and a
 * queued hash the catalogue lacks, which could not be put back (the node resolves every hash of an
 * edit), so the queue could not be restored exactly.
 */
export function refusals(player: PlayerAnswer, catalogue: Hash[]): string[] {
  const known = new Set(catalogue);
  const why = playbackRefusals(player);
  const unknown = [...new Set(player.queue.filter((h) => !known.has(h)))];
  if (unknown.length) why.push("Up next holds " + unknown.length + " track(s) the catalogue lacks, which could not be put back: " + unknown.slice(0, 3).join(", "));
  if (known.size < 2) why.push("the catalogue needs two distinct tracks");
  return why;
}

/**
 * The edit that puts the saved queue back from the queue the node holds now (`live`), or null when
 * it holds the saved one. `live` must be the queue the harness last installed (`known`; an edit it
 * cut off is settled first, see `lateEdit`): anything else is someone else's change, which the
 * harness does not overwrite: it throws.
 */
export function restoreFrom(saved: Hash[], live: Hash[], known: Hash[]): Edit | null {
  if (sameQueue(live, saved)) return null;
  if (sameQueue(live, known)) return { expect: live, next: saved };
  throw new Error("the node's Up next (" + live.length + " rows) is not the one the harness last set (" + known.length + " rows)");
}

/** What the node's queue (`live`) says of an edit the harness cut off: it landed, it has not (yet), or someone else changed Up next. */
export function lateEdit(live: Hash[], pending: Edit): "landed" | "not yet" | "other" {
  if (sameQueue(live, pending.next)) return "landed";
  if (sameQueue(live, pending.expect)) return "not yet";
  return "other";
}

export const sameQueue = (a: Hash[], b: Hash[]): boolean => a.length === b.length && a.every((h, i) => h === b[i]);

/** `n` rows, in words. */
const rowCount = (n: number) => (n === 1 ? "1 row" : n + " rows");

/** A hash as the messages name it: its first 8 hex digits. */
const shortHash = (h: Hash) => h.replace(/^sha256:/, "").slice(0, 8);

/** At most this many rows are named where a queue differs from the one expected. */
const NAMED_ROWS = 3;

/**
 * How `got` differs from `want`, in words: the rows from the first that differs (at most NAMED_ROWS
 * of them, to the last that differs), what they hold and what was expected, and the lengths when
 * they differ. "" when they are the same.
 */
export function queueDifference(got: Hash[], want: Hash[]): string {
  if (sameQueue(got, want)) return "";
  const length = got.length === want.length ? "" : rowCount(got.length) + " where " + want.length + " were expected";
  let first = 0;
  while (first < got.length && first < want.length && got[first] === want[first]) first++;
  let last = Math.max(got.length, want.length) - 1;
  while (last > first && got[last] === want[last]) last--;
  const end = Math.min(last, first + NAMED_ROWS - 1);
  const names = (q: Hash[]) => q.slice(first, end + 1).map(shortHash).join(", ") || "nothing";
  const one = first === end;
  const rows = (one ? "row " + first + " holds " : "rows " + first + "-" + end + " hold ") + names(got) + " where " + names(want) + (one ? " was" : " were") + " expected";
  return [length, rows].filter(Boolean).join("; ");
}

/**
 * Why an edit through the page did not land, or null when it did: the node took it (`ok`) and the
 * page's Up next (`got`) is the edit's `next`. Says whether the node refused it, whether the page
 * still holds the queue from before the edit, and how its Up next differs from the one expected.
 */
export function missedEdit(ok: boolean, got: Hash[], edit: Edit): string | null {
  const landed = sameQueue(got, edit.next);
  if (ok && landed) return null;
  const refused = ok ? "" : "the node did not take it (no 2xx answer)";
  const queue = landed
    ? "though the console's Up next is the queue it asked for"
    : "the console's Up next (" + rowCount(got.length) + ") " + (sameQueue(got, edit.expect) ? "is still the queue from before the edit" : "is neither the queue it asked for nor the one before it") + ": " + queueDifference(got, edit.next);
  return [refused, queue].filter(Boolean).join(", ");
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

/** The samples of one scenario of one target at one queue length, in ms. */
export interface Series {
  target: Target;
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

/** A series' first columns: its target, length and scenario. */
const where = (s: Series) => [s.target.padEnd(12), String(s.rows).padStart(6), s.scenario.padEnd(10)].join("  ");

/** The result as a table: one line per target, queue length and scenario, median and p95 in ms; a redraw over budget is marked. */
export function table(r: Result): string {
  const head = r.label + " (" + r.node + ", asset " + r.asset + ", cpu x" + r.cpuThrottle + ", " + r.at + ")";
  const lines = r.series.map((s) => {
    const m = summarize(s.ms);
    return [where(s), ms(m.median).padStart(8), ms(m.p95).padStart(8), overBudget(s) ? "  over " + BUDGET_MS + " ms" : ""].join("  ");
  });
  return [head, "target          rows  scenario      median      p95", ...lines].join("\n");
}

/**
 * A result whose every series names its target, or a throw: a file from before the panel and the
 * view were measured apart holds samples of both at once, which compare with neither.
 */
function targeted(r: Result): Result {
  if (r.series.some((s) => !TARGETS.includes(s.target))) {
    throw new Error(r.label + ": its series name no target: it was measured on #/queue before the panel and the view were measured apart (#274), so each sample holds both; measure it again");
  }
  return r;
}

/**
 * Two results side by side, `a` (today's rows) against `b` (the candidate): median and p95 of each,
 * and b's p95 over a's, a series only against the same target, length and scenario. Series only
 * one of them has are listed as missing, never dropped.
 */
export function compare(a: Result, b: Result): string {
  targeted(a);
  targeted(b);
  const key = (s: Series) => s.target + " " + s.rows + " " + s.scenario;
  const bs = new Map(b.series.map((s) => [key(s), s]));
  const seen = new Set<string>();
  const lines: string[] = [];
  const cell = (s: Series | undefined) => (s ? ms(summarize(s.ms).median).padStart(8) + ms(summarize(s.ms).p95).padStart(8) : "     missing    ");
  const row = (s: Series, x: Series | undefined, y: Series | undefined) => {
    const ratio = x && y ? (summarize(y.ms).p95 / summarize(x.ms).p95).toFixed(2) + "x" : "";
    const flag = (x && overBudget(x)) || (y && overBudget(y)) ? "  over " + BUDGET_MS + " ms" : "";
    lines.push([where(s), cell(x), cell(y), ratio.padStart(7)].join("  ") + flag);
  };
  for (const s of a.series) {
    seen.add(key(s));
    row(s, s, bs.get(key(s)));
  }
  for (const s of b.series) if (!seen.has(key(s))) row(s, undefined, s);
  return [
    "a: " + a.label + " (asset " + a.asset + ", cpu x" + a.cpuThrottle + ")",
    "b: " + b.label + " (asset " + b.asset + ", cpu x" + b.cpuThrottle + ")",
    "target          rows  scenario    a median   a p95  b median   b p95  b/a p95",
    ...lines,
  ].join("\n");
}

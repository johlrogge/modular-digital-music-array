// One measurement of a node's library (#274 S3): refuse, connect, measure, put the marks back.
// The node is spoken to over HTTP (the global fetch, at the origin `connect` gives); the page through
// a `LibraryDriver` (library.ts drives the console's page in headless Chromium; the tests a stub).
// Nothing but the one-row change writes on the node: a real mark and unmark of one drawn track
// (Joakim's choice), each a fact in the node's log for good. Every track it marked is unmarked
// again on every way out, a failure or Ctrl-C included, and the count of facts is said.
import type { Drawn } from "./gate.ts";
import type { MarkAnswer, Settled, Sort } from "./libraryProbe.ts";
import {
  type ApiTrack,
  DEEP_ROW,
  type DrawnRow,
  hasDepth,
  type Hash,
  type Length,
  type LibraryResult,
  type LibrarySeries,
  lengths,
  MARK,
  markFactsAtMost,
  oneRowTrack,
  PLAN,
  sampleName,
  type Scenario,
  SYNTHETIC_NOTE,
} from "./libraryPlan.ts";
import { type PlayerAnswer, playbackRefusals, productionRefusal } from "./refusals.ts";
import { type Clock, getJson, judged, message, postJson, type Sampled, within } from "./runKit.ts";

/** The console's page, as the run uses it (libraryProbe.ts). */
export interface LibraryDriver {
  /** Wait until the page holds the node's catalogue; the console's asset tag. */
  ready(catalogueLength: number): Promise<string>;
  /** The made-up catalogue of `rows` tracks served to the browser and loaded (null: the node's own); the page's track count. */
  catalogue(rows: number | null): Promise<number>;
  show(): Promise<void>;
  firstDraw(): Promise<Drawn>;
  noChange(): Promise<Drawn>;
  mark(hash: Hash, on: boolean, timed: boolean): Promise<MarkAnswer>;
  settle(hash: Hash, on: boolean): Promise<Settled>;
  sortNow(): Promise<Sort>;
  setSort(sort: Sort): Promise<void>;
  sort(): Promise<Drawn>;
  top(): Promise<void>;
  scroll(): Promise<Drawn>;
  end(): Promise<Drawn>;
  /** Not timed: from the top, scrolled to row `row`; how many rows the list draws. */
  deep(row: number): Promise<number>;
  calm(): Promise<void>;
  drawnRows(): Promise<DrawnRow[]>;
}

export interface LibraryEnv {
  /** The node's name: the identity in the files and the messages. */
  node: string;
  /** Its address (node-address.sh's), checked against production too. */
  address: string;
  /** The production names (check-host.sh's PRODUCTION_NAMES, refusals.ts productionNames). */
  productionNames: readonly string[];
  /** The origin the node's console answers at; a throw if it does not. Asked once the node is known not to be production. */
  connect(): Promise<string>;
  label: string;
  cpuThrottle: number;
  runs: number;
  warmups: number;
  open(origin: string): Promise<{ driver: LibraryDriver; close(): Promise<void> }>;
  save(name: string, text: string): Promise<string>;
  log(line: string): void;
  signal: AbortSignal;
  callTimeoutMs: number;
  /** How long the put-back waits before it reads the marks when a mark call was cut off: it may still land. */
  lateMarkMs: number;
  clock: Clock;
  stamp: string;
}

type Reached = LibraryEnv & { origin: string };

/** The marks the run wrote: every track it sent a mark call for, the facts known to have landed, and the call whose landing is not known. */
interface Marked {
  touched: Set<Hash>;
  facts: number;
  /**
   * The call the run stopped on without knowing whether it landed (null: none): one it never had an
   * answer to (`cutOff`: it may still land) or one the page said did not land. unmarkAll reads the
   * node and counts it when its effect shows there.
   */
  unsure: { hash: Hash; on: boolean; cutOff: boolean } | null;
}

/** The driver, each call bounded by the timeout and cut off by Ctrl-C. */
function bounded(env: LibraryEnv, d: LibraryDriver): LibraryDriver {
  const b = <T>(what: string, p: () => Promise<T>) => within(p(), what, env.callTimeoutMs, env.clock, env.signal);
  return {
    ready: (n) => b("waiting for the page", () => d.ready(n)),
    catalogue: (rows) => b("loading the catalogue", () => d.catalogue(rows)),
    show: () => b("showing the library", () => d.show()),
    firstDraw: () => b("a first draw", () => d.firstDraw()),
    noChange: () => b("a no-change redraw", () => d.noChange()),
    mark: (hash, on, timed) => b(on ? "a mark" : "an unmark", () => d.mark(hash, on, timed)),
    settle: (hash, on) => b("settling the mark", () => d.settle(hash, on)),
    sortNow: () => b("reading the sort", () => d.sortNow()),
    setSort: (s) => b("putting the sort back", () => d.setSort(s)),
    sort: () => b("a sort", () => d.sort()),
    top: () => b("going to the top", () => d.top()),
    scroll: () => b("a scroll", () => d.scroll()),
    end: () => b("an End", () => d.end()),
    deep: (row) => b("scrolling to row " + row, () => d.deep(row)),
    calm: () => b("waiting for the page to go quiet", () => d.calm()),
    drawnRows: () => b("reading the drawn rows", () => d.drawnRows()),
  };
}

/** Why production is refused (refusals.ts productionRefusal). */
const PRODUCTION_WHY = "the library measurement writes mark facts for good, so it runs only on a test node such as mdma-stage2.local";

const tracksOf = (at: Reached) => getJson<ApiTrack[]>(at, "/api/tracks");
const player = (at: Reached) => getJson<PlayerAnswer>(at, "/api/player");
const liked = (t: ApiTrack | undefined) => !!t && (t.marks ?? []).includes(MARK);

/** Measure `env.node`'s library: the result, or a throw after the marks were put back (or after saying they could not be). */
export async function measureLibrary(env: LibraryEnv): Promise<LibraryResult | null> {
  const production = productionRefusal(env.node, env.address, env.productionNames, PRODUCTION_WHY);
  if (production) throw new Error("not measuring on " + env.node + ": " + production);
  const at: Reached = { ...env, origin: await env.connect() };
  const before = await player(at);
  const real = await tracksOf(at);
  const no = playbackRefusals(before);
  if (real.length < 2) no.push("the catalogue needs two tracks");
  if (no.length) throw new Error("not measuring on " + env.node + ":\n  " + no.join("\n  "));
  const steps = lengths(real.length);
  env.log(
    "the one-row change marks one drawn track " + MARK + " and unmarks it, through the console's own API: up to " +
      markFactsAtMost(steps.length, env.warmups, env.runs) + " mark facts on " + env.node + ", for good",
  );

  const marked: Marked = { touched: new Set(), facts: 0, unsure: null };
  const series: LibrarySeries[] = [];
  let asset = "unknown";
  let failure: unknown = null;
  let browser: { driver: LibraryDriver; close(): Promise<void> } | null = null;
  try {
    browser = await within(env.open(at.origin), "opening the console's page", env.callTimeoutMs, env.clock, env.signal);
    const page = bounded(env, browser.driver);
    asset = await page.ready(real.length);
    env.log("console asset " + asset + ", catalogue " + real.length + " tracks");
    for (const len of steps) {
      const now = playbackRefusals(await player(at));
      if (now.length) throw new Error("stopped before " + len.rows + " rows: " + now.join("; "));
      await measureLength(at, page, real, len, marked, series);
    }
  } catch (e) {
    failure = e;
  } finally {
    if (browser) await browser.close();
  }

  // Saved once the marks are back (or could not be put back), so the file has the run's every mark fact.
  const save = async (): Promise<LibraryResult | null> => {
    if (!series.length) return null;
    const result: LibraryResult = {
      label: env.label,
      node: env.node,
      asset,
      cpuThrottle: env.cpuThrottle,
      at: new Date().toISOString(),
      realTracks: real.length,
      synthetic: SYNTHETIC_NOTE,
      markFacts: marked.facts,
      series,
    };
    const file = await env.save("library-" + env.label + "-" + env.stamp + (failure ? "-partial" : "") + ".json", JSON.stringify(result, null, 1));
    env.log("samples in " + file);
    return result;
  };
  try {
    await unmarkAll(at, marked);
  } catch (e) {
    await save();
    if (failure) env.log("the measurement failed first: " + message(failure));
    throw e;
  }
  const result = await save();
  if (failure) throw failure;
  return result;
}

/**
 * Take the mark off every track the run marked, from here, not through the page (the browser may be
 * gone): the console's POST /api/marks, as the page's unmark sends it. The node's marks are read
 * first, after `lateMarkMs` when a call was cut off; a call whose landing was not known is counted
 * when the node shows it (a mark: the track is marked; an unmark: it is not); each touched track
 * still marked is unmarked, then the marks are read again. Says how many facts the run wrote.
 */
async function unmarkAll(at: Reached, marked: Marked): Promise<void> {
  const failed = (why: string) =>
    new Error("MARKS NOT PUT BACK: " + why + "\n  the run marked " + [...marked.touched].join(", ") + " " + MARK + "; take it off by hand\n  " + marked.facts + " mark facts written");
  if (!marked.touched.size) {
    at.log("0 mark facts written on " + at.node);
    return;
  }
  try {
    const unsure = marked.unsure;
    if (unsure?.cutOff) {
      at.log("a mark call was cut off: waiting " + at.lateMarkMs / 1000 + " s in case it still lands, then putting the marks back");
      await at.clock.sleep(at.lateMarkMs);
    }
    const now = new Map((await tracksOf(at)).map((t) => [t.hash, t]));
    if (unsure && liked(now.get(unsure.hash)) === unsure.on) {
      marked.facts++;
      at.log("the " + (unsure.on ? "mark" : "unmark") + " the run stopped on landed on " + at.node + ": counted");
    }
    marked.unsure = null;
    for (const hash of marked.touched) {
      if (!liked(now.get(hash))) continue;
      const answer = await postJson<{ changed?: Hash[] }>(at, "/api/marks", { action: "unmark", hashes: [hash], mark: MARK }, "the unmark");
      marked.facts += answer?.changed?.length ?? 0;
    }
    const after = new Map((await tracksOf(at)).map((t) => [t.hash, t]));
    const still = [...marked.touched].filter((h) => liked(after.get(h)));
    if (still.length) throw new Error(still.join(", ") + " still " + MARK + " after the unmark");
  } catch (e) {
    throw failed(message(e));
  }
  at.log("marks put back (" + marked.touched.size + " track" + (marked.touched.size === 1 ? "" : "s") + "): " + marked.facts + " mark facts written on " + at.node);
}

const rule = (scenario: Scenario) => ({
  name: PLAN.name,
  rows: "library",
  mayStayUnchanged: PLAN.mayStayUnchanged.includes(scenario),
  mayDrawNothing: PLAN.budgetOnly.includes(scenario),
});

/** Measure every scenario at one length, each one's samples added to `series` as it ends: a failure later keeps them (the partial file). */
async function measureLength(env: Reached, page: LibraryDriver, real: ApiTrack[], len: Length, marked: Marked, series: LibrarySeries[]): Promise<void> {
  const rows = await page.catalogue(len.catalogue === "real" ? null : len.rows);
  if (rows !== len.rows) throw new Error("the page holds " + rows + " tracks where " + len.rows + " (" + len.catalogue + ") were served");
  env.log("library: " + len.rows + " rows (" + len.catalogue + ")");
  await page.show();
  // From the top, with only the first page of rows: the last length's End left the page scrolled
  // down, and a draw there pages rows in up to where it is (seen on stage2: 6–9 s first draws).
  await page.top();
  const total = env.warmups + env.runs;
  const run = async (scenario: Scenario, once: (r: number) => Promise<Sampled>) => {
    const ms: number[] = [];
    for (let r = 0; r < total; r++) {
      if (env.signal.aborted) throw new Error("interrupted");
      const v = judged(await once(r), rule(scenario), sampleName(scenario, r, env.warmups, env.runs));
      if (r >= env.warmups) ms.push(v);
      await page.calm();
    }
    series.push({ target: "library", rows: len.rows, catalogue: len.catalogue, scenario, ms });
    env.log("  library " + scenario + " done");
  };
  for (const scenario of PLAN.scenarios) {
    if (scenario === "first-draw") await run(scenario, () => page.firstDraw());
    else if (scenario === "no-change") await run(scenario, () => page.noChange());
    else if (scenario === "one-row") {
      await page.top();
      const hash = oneRowTrack(await page.drawnRows(), real);
      // A failure here leaves the track to unmarkAll, which runs on every way out.
      const seen = { facts: 0, reloads: 0, marks: 0 };
      const settle = async (name: string, on: boolean) => {
        const s = await settled(page, name, hash, on);
        seen.marks++;
        seen.facts += s.facts;
        if (s.reloaded) seen.reloads++;
      };
      await run(scenario, async (r) => {
        const on = r % 2 === 0;
        const a = await markCall(page, marked, hash, on, true);
        await settle(sampleName(scenario, r, env.warmups, env.runs), on);
        return a;
      });
      // An odd count leaves it marked: off again before the next scenario, not timed.
      if (total % 2 === 1) {
        await markCall(page, marked, hash, false, false);
        await settle("the unmark after library one-row", false);
      }
      env.log(
        "  library one-row: " + seen.marks + " marks repainted the heart in place; " + seen.facts + " Facts events reached the page, " +
          seen.reloads + " catalogue reloads followed",
      );
    } else if (scenario === "sort") {
      // The sort is the page's (its local storage, in a profile the browser's close removes): put
      // back for the scenarios after, so they draw the order the first ones did.
      const was = await page.sortNow();
      await run(scenario, () => page.sort());
      await page.setSort(was);
    } else if (scenario === "scroll") {
      await run(scenario, async () => {
        await page.top();
        return page.scroll();
      });
    } else if (scenario === "end") {
      await run(scenario, async () => {
        await page.top();
        return page.end();
      });
    } else if (scenario === "no-change-deep" && hasDepth(len.rows)) {
      // The same steps each sample, from a fresh list at the top; no mark, so no fact.
      const drawn = new Set<number>();
      await run(scenario, async () => {
        drawn.add(await page.deep(DEEP_ROW));
        return page.noChange();
      });
      env.log("  library no-change-deep: scrolled to row " + DEEP_ROW + " from the top each sample, the list drawing " + [...drawn].join(" or ") + " rows");
    }
  }
}

/**
 * What a mark of `hash` (`on`) left in the page, or a throw naming the call (`name`): the answer is
 * applied in place (the row's heart repainted, no catalogue reload), so its heart must show it; and
 * a Facts event that reached the page must have brought its catalogue reload within 5 s, or the
 * reload could land in a later sample, which would then hold its redraw.
 */
async function settled(page: LibraryDriver, name: string, hash: Hash, on: boolean): Promise<Settled> {
  const s = await page.settle(hash, on);
  if (!s.painted) {
    throw new Error(name + " left the heart of " + hash + " " + (on ? "unpressed" : "pressed") + ": the console did not repaint its answer in place");
  }
  if (s.facts > 0 && !s.reloaded) {
    throw new Error(name + " was followed by " + s.facts + " Facts event(s) but no catalogue reload within 5 s, so the reload could land in a later sample");
  }
  return s;
}

/**
 * One mark (`on`) or unmark of `hash` through the page, counted: its track is touched before the
 * call, a fact counted once it landed (the page's marks afterwards as asked). A call with no answer
 * is cut off (unmarkAll waits for it); one the page says did not land is a throw. Either is left
 * unsure, for unmarkAll to count from the node.
 */
async function markCall(page: LibraryDriver, marked: Marked, hash: Hash, on: boolean, timed: boolean): Promise<MarkAnswer> {
  marked.touched.add(hash);
  let a: MarkAnswer;
  try {
    a = await page.mark(hash, on, timed);
  } catch (e) {
    marked.unsure = { hash, on, cutOff: true };
    throw e;
  }
  const landed = a.marks.includes(MARK) === on;
  if (!a.ok || !landed) {
    marked.unsure = { hash, on, cutOff: false };
    throw new Error((on ? "the mark of " : "the unmark of ") + hash + " did not land: " + (a.ok ? "the page's marks are " + JSON.stringify(a.marks) : "the console did not take it"));
  }
  marked.facts++;
  return a;
}

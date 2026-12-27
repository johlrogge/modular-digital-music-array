// One measurement of a node's playlist workbench (#274 S4, brief D): refuse, connect, measure. The
// node is spoken to over HTTP (the global fetch, at the origin `connect` gives), and only read: its
// player and its catalogue. The page through a `WorkbenchDriver` (workbench.ts drives the console's
// page in headless Chromium; the tests a stub). The playlist is made up and served to the browser
// (workbenchPlan.ts servedPlaylist, gate.ts serveGet); no edit and no mark is made, so nothing is
// written on the node, and there is nothing to put back.
import type { Drawn } from "./gate.ts";
import type { ApiTrack, DrawnRow } from "./libraryPlan.ts";
import { type PlayerAnswer, playbackRefusals, productionRefusal } from "./refusals.ts";
import { type Clock, getJson, judged, type Sampled, within } from "./runKit.ts";
import { type Pane, PLAN, sampleName, type Scenario, type Snapshot, servedPlaylist, type Step, steps, SYNTHETIC_NOTE, type WorkbenchResult, type WorkbenchSeries } from "./workbenchPlan.ts";

/** The console's page, as the run uses it (workbenchProbe.ts). */
export interface WorkbenchDriver {
  /** Wait until the page holds the node's catalogue; the console's asset tag. */
  ready(catalogueLength: number): Promise<string>;
  /** The made-up catalogue of `rows` tracks served to the browser and loaded (null: the node's own); the page's track count. */
  catalogue(rows: number | null): Promise<number>;
  /** Serve `snapshot` as the workbench's playlist from now on. */
  playlist(snapshot: Snapshot): Promise<void>;
  show(): Promise<void>;
  firstDraw(): Promise<Drawn>;
  noChange(): Promise<Drawn>;
  top(pane: Pane): Promise<void>;
  scroll(): Promise<Drawn>;
  end(): Promise<Drawn>;
  step(): Promise<Drawn>;
  calm(): Promise<void>;
  drawnRows(pane: Pane): Promise<DrawnRow[]>;
  /** The playlist's length as the playlist pane says it. */
  lines(): Promise<number>;
}

export interface WorkbenchEnv {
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
  open(origin: string): Promise<{ driver: WorkbenchDriver; close(): Promise<void> }>;
  save(name: string, text: string): Promise<string>;
  log(line: string): void;
  signal: AbortSignal;
  callTimeoutMs: number;
  clock: Clock;
  stamp: string;
}

type Reached = WorkbenchEnv & { origin: string };

/** Why production is refused (refusals.ts productionRefusal), though the run writes nothing. */
const PRODUCTION_WHY = "the console measurements run only on a test node such as mdma-stage2.local";

/** The driver, each call bounded by the timeout and cut off by Ctrl-C. */
function bounded(env: WorkbenchEnv, d: WorkbenchDriver): WorkbenchDriver {
  const b = <T>(what: string, p: () => Promise<T>) => within(p(), what, env.callTimeoutMs, env.clock, env.signal);
  return {
    ready: (n) => b("waiting for the page", () => d.ready(n)),
    catalogue: (rows) => b("loading the catalogue", () => d.catalogue(rows)),
    playlist: (s) => b("serving the playlist", () => d.playlist(s)),
    show: () => b("showing the workbench", () => d.show()),
    firstDraw: () => b("a first draw", () => d.firstDraw()),
    noChange: () => b("a no-change redraw", () => d.noChange()),
    top: (pane) => b("going to the top", () => d.top(pane)),
    scroll: () => b("a scroll", () => d.scroll()),
    end: () => b("an End", () => d.end()),
    step: () => b("a cursor step", () => d.step()),
    calm: () => b("waiting for the page to go quiet", () => d.calm()),
    drawnRows: (pane) => b("reading the drawn rows", () => d.drawnRows(pane)),
    lines: () => b("reading the playlist's line count", () => d.lines()),
  };
}

const player = (at: Reached) => getJson<PlayerAnswer>(at, "/api/player");

/** Measure `env.node`'s workbench: the result (saved, partial when a step failed), or a throw. */
export async function measureWorkbench(env: WorkbenchEnv): Promise<WorkbenchResult | null> {
  const production = productionRefusal(env.node, env.address, env.productionNames, PRODUCTION_WHY);
  if (production) throw new Error("not measuring on " + env.node + ": " + production);
  const at: Reached = { ...env, origin: await env.connect() };
  const before = await player(at);
  const real = await getJson<ApiTrack[]>(at, "/api/tracks");
  const no = playbackRefusals(before);
  if (real.length < 2) no.push("the catalogue needs two tracks");
  if (no.length) throw new Error("not measuring on " + env.node + ":\n  " + no.join("\n  "));
  const hashes = real.map((t) => t.hash);
  env.log("the playlist is made up and served to the browser only; nothing is written on " + env.node);

  const series: WorkbenchSeries[] = [];
  let asset = "unknown";
  let failure: unknown = null;
  let browser: { driver: WorkbenchDriver; close(): Promise<void> } | null = null;
  try {
    browser = await within(env.open(at.origin), "opening the console's page", env.callTimeoutMs, env.clock, env.signal);
    const page = bounded(env, browser.driver);
    asset = await page.ready(real.length);
    env.log("console asset " + asset + ", catalogue " + real.length + " tracks");
    let loaded: number | null | undefined = undefined;
    for (const step of steps(real.length)) {
      const now = playbackRefusals(await player(at));
      if (now.length) throw new Error("stopped before " + step.rows + " rows, playlist " + step.lines + ": " + now.join("; "));
      const rows = step.catalogue === "real" ? null : step.rows;
      if (rows !== loaded) {
        const n = await page.catalogue(rows);
        if (n !== step.rows) throw new Error("the page holds " + n + " tracks where " + step.rows + " (" + step.catalogue + ") were served");
        loaded = rows;
      }
      await measureStep(at, page, hashes, step, series);
    }
  } catch (e) {
    failure = e;
  } finally {
    if (browser) await browser.close();
  }

  let result: WorkbenchResult | null = null;
  if (series.length) {
    result = { label: env.label, node: env.node, asset, cpuThrottle: env.cpuThrottle, at: new Date().toISOString(), realTracks: real.length, synthetic: SYNTHETIC_NOTE, series };
    const file = await env.save("workbench-" + env.label + "-" + env.stamp + (failure ? "-partial" : "") + ".json", JSON.stringify(result, null, 1));
    env.log("samples in " + file);
  }
  if (failure) throw failure;
  return result;
}

const rule = (scenario: Scenario) => ({
  name: PLAN.name,
  rows: "workbench",
  mayStayUnchanged: PLAN.mayStayUnchanged.includes(scenario),
  mayDrawNothing: PLAN.budgetOnly.includes(scenario),
});

/** Measure every scenario at one step, each one's samples added to `series` as it ends: a failure later keeps them (the partial file). */
async function measureStep(env: Reached, page: WorkbenchDriver, hashes: string[], step: Step, series: WorkbenchSeries[]): Promise<void> {
  const where = step.rows + " rows (" + step.catalogue + "), playlist " + step.lines;
  const served = servedPlaylist(hashes, step.lines);
  await page.playlist(served);
  env.log("workbench: " + where);
  await page.show();
  await page.top("pl");
  // The playlist pane draws the served playlist: its length, and its lines each at its place. A pane
  // still drawing the last step's playlist would measure that one.
  const drawn = await page.drawnRows("pl");
  const count = await page.lines();
  if (count !== step.lines || !drawn.length || drawn.some((r) => served.entries[r.at]?.hash !== r.hash)) {
    throw new Error("the playlist pane does not draw the served playlist of " + step.lines + " lines (it says " + count + " lines, " + drawn.length + " rows drawn)");
  }
  const total = env.warmups + env.runs;
  const run = async (scenario: Scenario, once: () => Promise<Sampled>) => {
    const ms: number[] = [];
    for (let r = 0; r < total; r++) {
      if (env.signal.aborted) throw new Error("interrupted");
      const v = judged(await once(), rule(scenario), sampleName(scenario, r, env.warmups, env.runs));
      if (r >= env.warmups) ms.push(v);
      await page.calm();
    }
    series.push({ target: "workbench", rows: step.rows, catalogue: step.catalogue, lines: step.lines, scenario, ms });
    env.log("  workbench " + scenario + " done");
  };
  // Every sample starts from a fresh top (the workbench mounted anew at the top of the page): a
  // scroll or End left the page scrolled down, a step moved the focus and the cursor, and a first
  // draw on a page left scrolled down would draw rows down to where it is.
  const from = (pane: Pane, sample: () => Promise<Drawn>) => async () => {
    await page.top(pane);
    return sample();
  };
  const SAMPLES: Record<Scenario, () => Promise<Sampled>> = {
    "first-draw": from("lib", () => page.firstDraw()),
    "no-change": from("lib", () => page.noChange()),
    scroll: from("lib", () => page.scroll()),
    end: from("lib", () => page.end()),
    "cursor-step": from("pl", () => page.step()),
  };
  for (const scenario of PLAN.scenarios) await run(scenario, SAMPLES[scenario]);
}

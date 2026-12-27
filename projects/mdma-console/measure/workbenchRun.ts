// One measurement of a node's playlist workbench (#274 S4, brief D): refuse, connect, measure. The
// node is spoken to over HTTP (the global fetch, at the origin `connect` gives), and only read: its
// player and its catalogue (runKit.ts readOnlyRun). The page through a `WorkbenchDriver` (workbench.ts
// drives the console's page in headless Chromium; the tests a stub). The playlist is made up and
// served to the browser (workbenchPlan.ts servedPlaylist, gate.ts serveGet); no edit and no mark is
// made, so nothing is written on the node, and there is nothing to put back.
import type { Drawn } from "./gate.ts";
import type { DrawnRow } from "./libraryPlan.ts";
import { type ReadOnlyEnv, readOnlyRun, type Sampled, sampled } from "./runKit.ts";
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

export type WorkbenchEnv = ReadOnlyEnv<WorkbenchDriver>;

/** Measure `env.node`'s workbench: the result (saved, partial when a step failed), or a throw. */
export function measureWorkbench(env: WorkbenchEnv): Promise<WorkbenchResult | null> {
  // The catalogue the page holds: each is loaded once, for both its playlists.
  let loaded: number | null | undefined = undefined;
  return readOnlyRun<WorkbenchDriver, Step, WorkbenchSeries>(env, {
    name: "workbench",
    calls: {
      ready: "waiting for the page",
      catalogue: "loading the catalogue",
      playlist: "serving the playlist",
      show: "showing the workbench",
      firstDraw: "a first draw",
      noChange: "a no-change redraw",
      top: "going to the top",
      scroll: "a scroll",
      end: "an End",
      step: "a cursor step",
      calm: "waiting for the page to go quiet",
      drawnRows: "reading the drawn rows",
      lines: "reading the playlist's line count",
    },
    says: "the playlist is made up and served to the browser only; nothing is written on " + env.node,
    synthetic: SYNTHETIC_NOTE,
    steps,
    where: (step) => step.rows + " rows, playlist " + step.lines,
    async measure(page, real, step, series) {
      const rows = step.catalogue === "real" ? null : step.rows;
      if (rows !== loaded) {
        const n = await page.catalogue(rows);
        if (n !== step.rows) throw new Error("the page holds " + n + " tracks where " + step.rows + " (" + step.catalogue + ") were served");
        loaded = rows;
      }
      await measureStep(env, page, real.map((t) => t.hash), step, series);
    },
  });
}

const rule = (scenario: Scenario) => ({
  name: PLAN.name,
  rows: "workbench",
  mayStayUnchanged: PLAN.mayStayUnchanged.includes(scenario),
  mayDrawNothing: PLAN.budgetOnly.includes(scenario),
});

/** Measure every scenario at one step, each one's samples added to `series` as it ends: a failure later keeps them (the partial file). */
async function measureStep(env: WorkbenchEnv, page: WorkbenchDriver, hashes: string[], step: Step, series: WorkbenchSeries[]): Promise<void> {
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
  const run = async (scenario: Scenario, once: () => Promise<Sampled>) => {
    const { ms } = await sampled(env, () => page.calm(), rule(scenario), (r) => sampleName(scenario, r, env.warmups, env.runs), once);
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

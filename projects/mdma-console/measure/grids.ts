/// <reference lib="deno.ns" />
// The library grids' measurement (#262 S5.2's baseline), from the command line. gridsRun.ts does the
// measurement; this file gives it the console's page in headless Chromium, and cli.ts readOnlyMain the
// output directory and Ctrl-C (which stops the run after the sample under way).
//
//   deno run … grids.ts measure <node> <address> <label> <outDir> [--runs N] [--cpu-throttle X]
//   deno run … grids.ts compare <a.json> <b.json>
//
// The cards are whatever the console on <node> draws on #/library/albums: deploy the build to
// measure, then run it. Read-only: the catalogue is the node's own, then 1,000 and 10,000 made-up
// tracks as the library measurement's, served to this browser only, with one album's artist changed
// there by a catalogue event; the narrowing only asks. Production is refused all the same, by its
// names in scripts/deploy/check-host.sh, whatever the flags.
import type { Page } from "./cdp.ts";
import { args, cli, openConsole, readOnlyMain } from "./cli.ts";
import type { Drawn } from "./gate.ts";
import { type Card, changedCatalogue, compare, PLACE, RUNS, table, WARMUPS } from "./gridsPlan.ts";
import { installGridsProbe, type Timed } from "./gridsProbe.ts";
import { type GridsDriver, measureGrids } from "./gridsRun.ts";
import { syntheticCatalogue } from "./libraryPlan.ts";

/** The longest one page call (a 10,000-track first draw at cpu 4 included) or request to the node may take. */
const CALL_TIMEOUT_MS = 120_000;

/** The console's page at `origin` in `page`, driven through the grids probe. The run bounds every call (CALL_TIMEOUT_MS). */
async function pageDriver(page: Page, origin: string, cpuThrottle: number): Promise<GridsDriver> {
  const call = <T>(expr: string) => page.evaluate<T>("window.__grids." + expr);
  await openConsole(page, origin + "/" + PLACE.route, cpuThrottle);
  await page.evaluate("(" + String(installGridsProbe) + ")(" + args(PLACE) + ")");
  return {
    ready: (n) => call<{ asset: string }>("ready(" + args(n) + ")").then((r) => r.asset),
    catalogue: (rows) => call<number>("catalogue(" + args(rows) + ", " + String(syntheticCatalogue) + ", " + String(changedCatalogue) + ")"),
    show: () => call<void>("show()"),
    top: () => call<void>("top()"),
    firstDraw: () => call<Drawn>("firstDraw()"),
    catalogueEvent: (album, on) => call<Timed>("catalogueEvent(" + args(album, on) + ")"),
    narrowing: (text) => call<Timed>("narrowing(" + args(text) + ")"),
    noChange: () => call<Drawn>("noChange()"),
    calm: () => call<void>("calm()"),
    drawnCards: () => call<Card[]>("drawnCards()"),
  };
}

if (import.meta.main) {
  await cli((argv) => readOnlyMain({ file: "grids.ts", callTimeoutMs: CALL_TIMEOUT_MS, warmups: WARMUPS, runs: RUNS, driver: pageDriver, run: measureGrids, table, compare }, argv));
}

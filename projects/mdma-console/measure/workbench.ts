/// <reference lib="deno.ns" />
// The workbench measurement (#274 S4, brief D), from the command line. workbenchRun.ts does the
// measurement; this file gives it the console's page in headless Chromium, and cli.ts readOnlyMain the
// output directory and Ctrl-C (which stops the run after the sample under way).
//
//   deno run … workbench.ts measure <node> <address> <label> <outDir> [--runs N] [--cpu-throttle X]
//   deno run … workbench.ts compare <a.json> <b.json>
//
// The rows are whatever the console on <node> draws on #/playlist/<name>/edit: deploy the build to
// measure, then run it. Read-only: the playlist is made up and served to this browser only, the
// catalogue is the node's own and then 1,000 and 10,000 made-up rows as the library measurement's,
// and no edit or mark is made. Production is refused all the same, by its names in
// scripts/deploy/check-host.sh, whatever the flags.
import type { Page } from "./cdp.ts";
import { args, cli, openConsole, readOnlyMain } from "./cli.ts";
import type { Drawn } from "./gate.ts";
import { type DrawnRow, syntheticCatalogue } from "./libraryPlan.ts";
import { compare, OPEN_ROUTE, PLACE, RUNS, table, WARMUPS } from "./workbenchPlan.ts";
import { installWorkbenchProbe } from "./workbenchProbe.ts";
import { measureWorkbench, type WorkbenchDriver } from "./workbenchRun.ts";

/** The longest one page call (a 10,000-row first draw at cpu 4 included) or request to the node may take. */
const CALL_TIMEOUT_MS = 120_000;

/** The console's page at `origin` in `page`, driven through the workbench probe. The run bounds every call (CALL_TIMEOUT_MS). */
async function pageDriver(page: Page, origin: string, cpuThrottle: number): Promise<WorkbenchDriver> {
  const call = <T>(expr: string) => page.evaluate<T>("window.__workbench." + expr);
  await openConsole(page, origin + "/" + OPEN_ROUTE, cpuThrottle);
  await page.evaluate("(" + String(installWorkbenchProbe) + ")(" + args(PLACE) + ")");
  return {
    ready: (n) => call<{ asset: string }>("ready(" + args(n) + ")").then((r) => r.asset),
    catalogue: (rows) => call<number>("catalogue(" + args(rows) + ", " + String(syntheticCatalogue) + ")"),
    playlist: (s) => call<void>("playlist(" + args(s) + ")"),
    show: () => call<void>("show()"),
    firstDraw: () => call<Drawn>("firstDraw()"),
    noChange: () => call<Drawn>("noChange()"),
    top: (pane) => call<void>("top(" + args(pane) + ")"),
    scroll: () => call<Drawn>("scroll()"),
    end: () => call<Drawn>("end()"),
    step: () => call<Drawn>("step()"),
    calm: () => call<void>("calm()"),
    drawnRows: (pane) => call<DrawnRow[]>("drawnRows(" + args(pane) + ")"),
    lines: () => call<number>("lines()"),
  };
}

if (import.meta.main) {
  await cli((argv) =>
    readOnlyMain({ file: "workbench.ts", callTimeoutMs: CALL_TIMEOUT_MS, warmups: WARMUPS, runs: RUNS, driver: pageDriver, run: measureWorkbench, table, compare }, argv)
  );
}

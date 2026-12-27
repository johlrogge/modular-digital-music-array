/// <reference lib="deno.ns" />
// The workbench measurement (#274 S4, brief D), from the command line. workbenchRun.ts does the
// measurement; this file gives it the console's page in headless Chromium, the output directory and
// Ctrl-C (which stops the run after the sample under way).
//
//   deno run … workbench.ts measure <node> <address> <label> <outDir> [--runs N] [--cpu-throttle X]
//   deno run … workbench.ts compare <a.json> <b.json>
//
// The rows are whatever the console on <node> draws on #/playlist/<name>/edit: deploy the build to
// measure, then run it. Read-only: the playlist is made up and served to this browser only, the
// catalogue is the node's own and then 1,000 and 10,000 made-up rows as the library measurement's,
// and no edit or mark is made. Production is refused all the same, by its names in
// scripts/deploy/check-host.sh (read here, the one place they are defined), whatever the flags.
import type { Page } from "./cdp.ts";
import { args, cli, label, openConsole, option, session } from "./cli.ts";
import { connect } from "./address.ts";
import type { Drawn } from "./gate.ts";
import { type DrawnRow, syntheticCatalogue } from "./libraryPlan.ts";
import { productionNames } from "./refusals.ts";
import { realClock } from "./runKit.ts";
import { compare, OPEN_ROUTE, PLACE, RUNS, table, WARMUPS, type WorkbenchResult } from "./workbenchPlan.ts";
import { installWorkbenchProbe } from "./workbenchProbe.ts";
import { measureWorkbench, type WorkbenchDriver } from "./workbenchRun.ts";

/** The longest one page call (a 10,000-row first draw at cpu 4 included) or request to the node may take. */
const CALL_TIMEOUT_MS = 120_000;

const CHECK_HOST = new URL("../../../scripts/deploy/check-host.sh", import.meta.url);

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

async function measure(node: string, address: string, label: string, outDir: string, runs: number, cpuThrottle: number): Promise<void> {
  const names = productionNames(await Deno.readTextFile(CHECK_HOST));
  await session(outDir, "closing the browser (nothing on the node to put back)", async (s) => {
    const result = await measureWorkbench({
      node,
      address,
      productionNames: names,
      connect: () => connect(node, address),
      label,
      cpuThrottle,
      runs,
      warmups: WARMUPS,
      stamp: s.stamp,
      signal: s.signal,
      callTimeoutMs: CALL_TIMEOUT_MS,
      clock: realClock,
      log: s.log,
      save: s.save,
      open: async (origin) => {
        const browser = await s.browser();
        return { driver: await pageDriver(browser.page, origin, cpuThrottle), close: browser.close };
      },
    });
    if (result) console.log(table(result));
  });
}

async function main(argv: string[]): Promise<void> {
  const [cmd, ...rest] = argv;
  if (cmd === "measure" && rest.length >= 4) {
    const [node, address, name, outDir] = rest;
    return measure(node, address, label(name), outDir, option(rest, "--runs", RUNS), option(rest, "--cpu-throttle", 1));
  }
  if (cmd === "compare" && rest.length === 2) {
    const [a, b] = await Promise.all(rest.map(async (f) => JSON.parse(await Deno.readTextFile(f)) as WorkbenchResult));
    console.log(compare(a, b));
    return;
  }
  throw new Error("usage: workbench.ts measure <node> <address> <label> <outDir> [--runs N] [--cpu-throttle X] | compare <a.json> <b.json>");
}

if (import.meta.main) await cli(main);

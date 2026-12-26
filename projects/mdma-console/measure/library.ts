/// <reference lib="deno.ns" />
// The library measurement (#274 S3, brief H), from the command line. libraryRun.ts does the
// measurement; this file gives it the console's page in headless Chromium, the output directory and
// Ctrl-C (which stops the run after the sample under way; the marks are put back before it exits).
//
//   deno run … library.ts measure <node> <address> <label> <outDir> [--runs N] [--cpu-throttle X]
//   deno run … library.ts compare <a.json> <b.json>
//
// The rows are whatever the console on <node> draws on #/library/tracks: deploy the build to
// measure, then run it. The node's own catalogue is measured, then 1,000 and 10,000 rows of a
// made-up one that the gate serves to this browser only (libraryPlan.ts syntheticCatalogue). The
// one-row change writes real mark facts on the node (libraryRun.ts). Production is refused, by its
// names in scripts/deploy/check-host.sh (read here, the one place they are defined), whatever the flags.
import type { Page } from "./cdp.ts";
import { args, cli, label, option, session, waitForApp } from "./cli.ts";
import { connect } from "./address.ts";
import { type Drawn, installGate } from "./gate.ts";
import { installLibraryProbe, type MarkAnswer, type Settled, type Sort } from "./libraryProbe.ts";
import { compare, type DrawnRow, type LibraryResult, MARK, PLACE, RUNS, syntheticCatalogue, table, WARMUPS } from "./libraryPlan.ts";
import { type LibraryDriver, measureLibrary } from "./libraryRun.ts";
import { productionNames } from "./refusals.ts";
import { realClock } from "./runKit.ts";

/** The longest one page call (a 10,000-row first draw at cpu 4 included) or request to the node may take. */
const CALL_TIMEOUT_MS = 120_000;

/** How long the put-back waits for a cut-off mark call to land: longer than any page call the run waited for. */
const LATE_MARK_MS = CALL_TIMEOUT_MS + 30_000;

const CHECK_HOST = new URL("../../../scripts/deploy/check-host.sh", import.meta.url);

/** The console's page at `origin` in `page`, driven through the library probe. The run bounds every call (CALL_TIMEOUT_MS). */
async function pageDriver(page: Page, origin: string, cpuThrottle: number): Promise<LibraryDriver> {
  const call = <T>(expr: string) => page.evaluate<T>("window.__library." + expr);
  if (cpuThrottle !== 1) await page.send("Emulation.setCPUThrottlingRate", { rate: cpuThrottle });
  await page.send("Page.enable");
  await page.send("Page.addScriptToEvaluateOnNewDocument", { source: "(" + String(installGate) + ")()" });
  await page.send("Page.navigate", { url: origin + "/" + PLACE.route });
  await waitForApp(page);
  await page.evaluate("(" + String(installLibraryProbe) + ")(" + args(PLACE) + ")");
  return {
    ready: (n) => call<{ asset: string }>("ready(" + args(n) + ")").then((r) => r.asset),
    catalogue: (rows) => call<number>("catalogue(" + args(rows) + ", " + String(syntheticCatalogue) + ")"),
    show: () => call<void>("show()"),
    firstDraw: () => call<Drawn>("firstDraw()"),
    noChange: () => call<Drawn>("noChange()"),
    mark: (hash, on, timed) => call<MarkAnswer>("mark(" + args(hash, MARK, on, timed) + ")"),
    settle: (hash, on) => call<Settled>("settle(" + args(hash, on) + ")"),
    sortNow: () => call<Sort>("sortNow()"),
    setSort: (s) => call<void>("setSort(" + args(s) + ")"),
    sort: () => call<Drawn>("sort()"),
    top: () => call<void>("top()"),
    scroll: () => call<Drawn>("scroll()"),
    end: () => call<Drawn>("end()"),
    deep: (row) => call<number>("deep(" + args(row) + ")"),
    calm: () => call<void>("calm()"),
    drawnRows: () => call<DrawnRow[]>("drawnRows()"),
  };
}

async function measure(node: string, address: string, label: string, outDir: string, runs: number, cpuThrottle: number): Promise<void> {
  const names = productionNames(await Deno.readTextFile(CHECK_HOST));
  await session(outDir, "putting the marks back", async (s) => {
    const result = await measureLibrary({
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
      lateMarkMs: LATE_MARK_MS,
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
    const [a, b] = await Promise.all(rest.map(async (f) => JSON.parse(await Deno.readTextFile(f)) as LibraryResult));
    console.log(compare(a, b));
    return;
  }
  throw new Error("usage: library.ts measure <node> <address> <label> <outDir> [--runs N] [--cpu-throttle X] | compare <a.json> <b.json>");
}

if (import.meta.main) await cli(main);

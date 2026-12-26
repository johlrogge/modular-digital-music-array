/// <reference lib="deno.ns" />
// The Up next redraw measurement (#274, "Measure on stage2"), from the command line. run.ts does the
// measurement; this file gives it the console's page in headless Chromium, the output directory and
// Ctrl-C (which stops the run after the sample under way; the queue is put back before it exits).
//
//   deno run … upnext.ts measure <node> <address> <label> <outDir> [--runs N] [--cpu-throttle X]
//   deno run … upnext.ts compare <a.json> <b.json>
//
// The rows are whatever the console on <node> draws: deploy the branch to measure, then run it. Three
// targets are measured apart (upnextPlan.ts PLANS): the full player's Up next panel open, the same
// panel closed, and the #/queue view (with the closed panel redrawing beside it, as a user gets it).
// <node> is reached at <address>, the one its ssh config gives (scripts/deploy/node-address.sh, run by
// the recipe; address.ts): Deno and Chromium speak only to that, over plain HTTP.
import { altKey, type Page } from "./cdp.ts";
import { args, cli, label, option, session, waitForApp } from "./cli.ts";
import { type Drawn, type EditAnswer, installGate, installProbe } from "./probe.ts";
import { type Driver, measureNode, realClock } from "./run.ts";
import { connect } from "./address.ts";
import { compare, type DrawnRow, type Hash, places, type Result, RUNS, table, WARMUPS } from "./upnextPlan.ts";

/** The longest one page call (a fill of 10,000 rows included) or request to the node may take. */
const CALL_TIMEOUT_MS = 120_000;

// How long the restore watches for a cut-off edit to land late: longer than the request timeout a
// page fetch could still take. The run waits for no page call longer than CALL_TIMEOUT_MS, so a
// cut-off edit was sent at most that long ago; the watch gives it that long again, and 30 s more.
const LATE_EDIT_MS = CALL_TIMEOUT_MS + 30_000;

/**
 * The console's page at `origin` in `page`, driven through the probe. No call has a deadline of its
 * own: the run bounds each one with the same timeout (run.ts, CALL_TIMEOUT_MS).
 */
async function pageDriver(page: Page, origin: string, cpuThrottle: number): Promise<Driver> {
  const call = <T>(expr: string) => page.evaluate<T>("window.__upnext." + expr);
  if (cpuThrottle !== 1) await page.send("Emulation.setCPUThrottlingRate", { rate: cpuThrottle });
  await page.send("Page.enable");
  await page.send("Page.addScriptToEvaluateOnNewDocument", { source: "(" + String(installGate) + ")()" });
  await page.send("Page.navigate", { url: origin + "/#/queue" });
  await waitForApp(page);
  await page.evaluate("(" + String(installProbe) + ")(" + args(places()) + ")");
  return {
    ready: (q, c) => call<{ asset: string }>("ready(" + args(q, c) + ")").then((r) => r.asset),
    show: (target) => call<string | null>("show(" + args(target) + ")"),
    edit: (expect: Hash[], next: Hash[]) => call<EditAnswer>("edit(" + args(expect, next) + ")"),
    timedEdit: (expect: Hash[], next: Hash[]) => call<EditAnswer>("timedEdit(" + args(expect, next) + ")"),
    async altMove(at, key) {
      if (!(await call<boolean>("focusRow(" + at + ")"))) throw new Error("no row at " + at + " to focus for the Alt-move");
      await call("armKey()");
      await altKey(page, key);
      return call<EditAnswer>("keyed()");
    },
    firstDraw: () => call<Drawn>("firstDraw()"),
    noChange: () => call<Drawn>("noChange()"),
    calm: () => call<void>("calm()"),
    drawnRows: () => call<DrawnRow[]>("drawnRows()"),
  };
}

function measure(node: string, address: string, label: string, outDir: string, runs: number, cpuThrottle: number): Promise<void> {
  return session(outDir, "putting Up next back", async (s) => {
    const result = await measureNode({
      connect: () => connect(node, address),
      node,
      label,
      cpuThrottle,
      runs,
      warmups: WARMUPS,
      stamp: s.stamp,
      signal: s.signal,
      callTimeoutMs: CALL_TIMEOUT_MS,
      lateEditMs: LATE_EDIT_MS,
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
    const [a, b] = await Promise.all(rest.map(async (f) => JSON.parse(await Deno.readTextFile(f)) as Result));
    console.log(compare(a, b));
    return;
  }
  throw new Error("usage: upnext.ts measure <node> <address> <label> <outDir> [--runs N] [--cpu-throttle X] | compare <a.json> <b.json>");
}

if (import.meta.main) await cli(main);

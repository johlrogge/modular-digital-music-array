/// <reference lib="deno.ns" />
// What every console measurement's command line (#274: upnext.ts, library.ts) shares: Ctrl-C, the
// browsers it started, the output directory, the page's load and the options.
import { connect } from "./address.ts";
import { launch, type Page } from "./cdp.ts";
import { installGate } from "./gate.ts";
import { productionNames } from "./refusals.ts";
import { type ReadOnlyEnv, realClock } from "./runKit.ts";

export const say = (s: string): void => console.error(s);

/** Arguments for a call in the page, as source text. */
export const args = (...v: unknown[]): string => v.map((x) => JSON.stringify(x)).join(",");

/** What a measurement's command line gives its run: Ctrl-C, the files, the log and a browser on the page. */
export interface Session {
  stamp: string;
  /** Aborted by Ctrl-C or SIGTERM. */
  signal: AbortSignal;
  log(line: string): void;
  /** Write `text` to the file `name` in the output directory; its path. */
  save(name: string, text: string): Promise<string>;
  /** A headless Chromium (devenv.nix's, MDMA_CHROMIUM) on a fresh page; closed with the session whatever happens. */
  browser(): Promise<{ page: Page; close(): Promise<void> }>;
}

/**
 * Run `fn` with a session writing to `outDir`. Ctrl-C (or a SIGTERM) aborts its signal, which cuts
 * off the page call under way; the run then closes the browser and puts back what it changed. The
 * listeners stay until `fn` ends: a second Ctrl-C must not end the process before that. Every
 * browser started is closed on the way out, also one whose page never opened.
 */
export async function session<T>(outDir: string, undoing: string, fn: (s: Session) => Promise<T>): Promise<T> {
  const stamp = new Date().toISOString().replace(/[:.]/g, "-");
  await Deno.mkdir(outDir, { recursive: true });
  const stop = new AbortController();
  const onSignal = () => {
    if (!stop.signal.aborted) say("interrupted: cutting off the page and " + undoing);
    stop.abort();
  };
  const signals: Deno.Signal[] = ["SIGINT", "SIGTERM"];
  for (const s of signals) Deno.addSignalListener(s, onSignal);
  const browsers: (() => Promise<void>)[] = [];
  try {
    return await fn({
      stamp,
      signal: stop.signal,
      log: say,
      save: async (name, text) => {
        const file = outDir + "/" + name;
        await Deno.writeTextFile(file, text);
        return file;
      },
      browser: () => launch(Deno.env.get("MDMA_CHROMIUM") || "chromium", (close) => browsers.push(close)),
    });
  } finally {
    await Promise.all(browsers.map((close) => close()));
    for (const s of signals) Deno.removeSignalListener(s, onSignal);
  }
}

/**
 * Open the console's page at `url` in `page` as a person has it, its CPU slowed `cpuThrottle` times,
 * with the gate (gate.ts) installed before the page's own scripts, and wait for its app.js. The page
 * is focused: a headless page has no focus of its own, and there its focus and blur events never
 * fire, so a focused row never tells its list it is the Tab stop (trackRow.ts `focusin`) and a draw
 * that windows it away hands the focus on, scrolling the page (#274). A page that loads without the
 * focus anyway is refused, not measured.
 */
export async function openConsole(page: Page, url: string, cpuThrottle: number): Promise<void> {
  if (cpuThrottle !== 1) await page.send("Emulation.setCPUThrottlingRate", { rate: cpuThrottle });
  await page.send("Emulation.setFocusEmulationEnabled", { enabled: true });
  await page.send("Page.enable");
  await page.send("Page.addScriptToEvaluateOnNewDocument", { source: "(" + String(installGate) + ")()" });
  await page.send("Page.navigate", { url });
  await waitForApp(page);
  if (!(await page.evaluate<boolean>("document.hasFocus()"))) {
    throw new Error("the console's page has no focus: its rows would not hear the focus events a person's page gives them");
  }
}

/** Wait until the console's page has loaded its app.js; a throw after 20 s. */
export async function waitForApp(page: Page): Promise<void> {
  for (let i = 0; i < 100; i++) {
    const has = await page.evaluate<boolean>('!!document.querySelector(\'script[type="module"][src*="/js/app.js"]\') && document.readyState === "complete"').catch(() => false);
    if (has) return;
    await new Promise((r) => setTimeout(r, 200));
  }
  throw new Error("the console's page did not load in 20 s");
}

/** The positive number after `name` in `argv`, else `fallback`. */
export function option(argv: string[], name: string, fallback: number): number {
  const i = argv.indexOf(name);
  if (i < 0) return fallback;
  const v = Number(argv[i + 1]);
  if (!(v > 0)) throw new Error(name + " needs a positive number");
  return v;
}

/** A label, checked: it is part of a file name. */
export function label(s: string): string {
  if (!/^[A-Za-z0-9._-]+$/.test(s)) throw new Error("the label is a file name part: letters, digits, '.', '_' and '-'");
  return s;
}

/** What a read-only harness's command line gives `readOnlyMain` (workbench.ts, grids.ts). */
export interface ReadOnlyCli<D, R> {
  /** The harness's file, as its usage names it ("grids.ts"). */
  file: string;
  /** The longest one page call or request to the node may take. */
  callTimeoutMs: number;
  warmups: number;
  runs: number;
  /** The console's page at `origin` in `page`, driven through the harness's probe. */
  driver(page: Page, origin: string, cpuThrottle: number): Promise<D>;
  run(env: ReadOnlyEnv<D>): Promise<R | null>;
  table(r: R): string;
  compare(a: R, b: R): string;
}

/** check-host.sh, where the production names are defined. */
export const CHECK_HOST = new URL("../../../scripts/deploy/check-host.sh", import.meta.url);

/**
 * A read-only harness from the command line: `measure <node> <address> <label> <outDir> [--runs N]
 * [--cpu-throttle X]` runs it in a session (the production names read from check-host.sh, the one
 * place they are defined) and prints its table; `compare <a.json> <b.json>` prints two results side by side.
 */
export async function readOnlyMain<D, R>(h: ReadOnlyCli<D, R>, argv: string[]): Promise<void> {
  const [cmd, ...rest] = argv;
  if (cmd === "measure" && rest.length >= 4) {
    const [node, address, name, outDir] = rest;
    const runs = option(rest, "--runs", h.runs);
    const cpuThrottle = option(rest, "--cpu-throttle", 1);
    const names = productionNames(await Deno.readTextFile(CHECK_HOST));
    await session(outDir, "closing the browser (nothing on the node to put back)", async (s) => {
      const result = await h.run({
        node,
        address,
        productionNames: names,
        connect: () => connect(node, address),
        label: label(name),
        cpuThrottle,
        runs,
        warmups: h.warmups,
        stamp: s.stamp,
        signal: s.signal,
        callTimeoutMs: h.callTimeoutMs,
        clock: realClock,
        log: s.log,
        save: s.save,
        open: async (origin) => {
          const browser = await s.browser();
          return { driver: await h.driver(browser.page, origin, cpuThrottle), close: browser.close };
        },
      });
      if (result) console.log(h.table(result));
    });
    return;
  }
  if (cmd === "compare" && rest.length === 2) {
    const [a, b] = await Promise.all(rest.map(async (f) => JSON.parse(await Deno.readTextFile(f)) as R));
    console.log(h.compare(a, b));
    return;
  }
  throw new Error("usage: " + h.file + " measure <node> <address> <label> <outDir> [--runs N] [--cpu-throttle X] | compare <a.json> <b.json>");
}

/** Run `main` with the process's arguments, saying its error and exiting 1 if it throws. */
export async function cli(main: (argv: string[]) => Promise<void>): Promise<void> {
  try {
    await main(Deno.args);
  } catch (e) {
    say(e instanceof Error ? e.message : String(e));
    Deno.exit(1);
  }
}

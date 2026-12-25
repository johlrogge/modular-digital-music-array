/// <reference lib="deno.ns" />
// The Up next redraw measurement (#274, "Measure on stage2"). Opens the node's console in headless
// Chromium on the Up next view, fills Up next through the console's own edit (POST /api/queue/edit,
// via actions.editQueue) at each length of upnextPlan.ts, times a first draw, a no-change redraw, a
// one-row change and an Alt-move, and puts the node's Up next back as it was. It never starts
// playback: it refuses a playing node, and only edits Up next and presses Alt+Up / Alt+Down on rows.
//
//   deno run … upnext.ts measure <node> <label> <outDir> [--runs N] [--cpu-throttle X]
//   deno run … upnext.ts compare <a.json> <b.json>
//
// The rows are whatever the console on <node> draws: deploy the branch to measure, then run it.
import { altKey, launch, type Page } from "./cdp.ts";
import { type EditAnswer, installProbe } from "./probe.ts";
import {
  altMoves,
  compare,
  type Edit,
  fill,
  type Hash,
  lengths,
  oneRowEdits,
  otherThan,
  type PlayerAnswer,
  refusals,
  restoreEdit,
  type Result,
  RUNS,
  sameQueue,
  type Scenario,
  type Series,
  table,
} from "./upnextPlan.ts";

const say = (s: string) => console.error(s);

async function getJson<T>(url: string): Promise<T> {
  const res = await fetch(url);
  if (!res.ok) throw new Error("GET " + url + ": " + res.status + " " + (await res.text()));
  return await res.json();
}

/** POST an edit to the node from here (the restore: it must work without the browser). The queue the node then holds. */
async function postEdit(origin: string, e: Edit): Promise<Hash[]> {
  const res = await fetch(origin + "/api/queue/edit", {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ expect: e.expect, queue: e.next }),
  });
  const body = await res.json().catch(() => ({}));
  if (!res.ok) throw new Error("the node refused the edit: " + res.status + " " + JSON.stringify(body).slice(0, 300));
  return body.queue;
}

const call = <T>(page: Page, expr: string) => page.evaluate<T>("window.__upnext." + expr);
const args = (...v: unknown[]) => v.map((x) => JSON.stringify(x)).join(",");

/** Tracks the queue the node holds as the harness last set it, so the restore knows what to expect. */
interface Known {
  queue: Hash[];
}

/** An edit through the page that must land: the page's queue afterwards is `next`, else it throws. */
function landed(a: EditAnswer, next: Hash[], what: string): EditAnswer {
  if (!a.ok || !sameQueue(a.queue, next)) throw new Error(what + " did not land: the console's Up next has " + a.queue.length + " rows, expected " + next.length);
  return a;
}

async function measureLength(page: Page, known: Known, catalogue: Hash[], n: number, runs: number, abort: () => void): Promise<Series[]> {
  const base = fill(catalogue, n);
  say("Up next: " + n + " rows");
  landed(await call<EditAnswer>(page, "edit(" + args(known.queue, base) + ")"), base, "the fill to " + n);
  known.queue = base;
  await call(page, "calm()");
  const series: Series[] = [];
  const run = async (scenario: Scenario, once: (r: number) => Promise<number>) => {
    const ms: number[] = [];
    for (let r = 0; r < runs; r++) {
      abort();
      ms.push(await once(r));
      await call(page, "calm()");
    }
    series.push({ rows: n, scenario, ms });
    say("  " + scenario + " done");
  };
  await run("first-draw", () => call<number>(page, "firstDraw()"));
  await run("no-change", () => call<number>(page, "noChange()"));
  const edits = oneRowEdits(base, otherThan(catalogue, base[1]), runs);
  await run("one-row", async (r) => {
    const a = landed(await call<EditAnswer>(page, "timedEdit(" + args(edits[r].expect, edits[r].next) + ")"), edits[r].next, "one-row change " + r);
    known.queue = edits[r].next;
    return a.ms!;
  });
  const moves = altMoves(known.queue, runs);
  await run("alt-move", async (r) => {
    const m = moves[r];
    if (!(await call<boolean>(page, "focusRow(" + m.at + ")"))) throw new Error("no row at " + m.at + " to focus for the Alt-move");
    await call(page, "armKey()");
    await altKey(page, m.key);
    const a = landed(await call<EditAnswer>(page, "keyed(10000)"), m.next, "Alt+" + m.key + " on row " + m.at);
    known.queue = m.next;
    return a.ms!;
  });
  return series;
}

async function measure(node: string, label: string, outDir: string, runs: number, cpuThrottle: number): Promise<void> {
  const origin = "http://" + node;
  const stamp = new Date().toISOString().replace(/[:.]/g, "-");
  await Deno.mkdir(outDir, { recursive: true });

  const player = await getJson<PlayerAnswer>(origin + "/api/player");
  const catalogue = (await getJson<{ hash?: string }[]>(origin + "/api/tracks")).flatMap((t) => (t.hash ? [t.hash] : []));
  const no = refusals(player, catalogue);
  if (no.length) throw new Error("not measuring on " + node + ":\n  " + no.join("\n  "));
  const saved = player.queue.slice();
  const savedFile = outDir + "/saved-queue-" + stamp + ".json";
  await Deno.writeTextFile(savedFile, JSON.stringify({ node, state: player.state, queue: saved }, null, 1));
  say("saved Up next (" + saved.length + " rows, " + player.state + ") to " + savedFile);

  const known: Known = { queue: saved };
  let stop = false;
  const onInt = () => {
    stop = true;
    say("interrupted: putting Up next back after this run");
  };
  Deno.addSignalListener("SIGINT", onInt);
  const abort = () => {
    if (stop) throw new Error("interrupted");
  };
  const browser = await launch(Deno.env.get("MDMA_CHROMIUM") || "chromium", outDir + "/profile-" + stamp);
  const series: Series[] = [];
  let asset = "unknown";
  let failure: unknown = null;
  try {
    const page = browser.page;
    if (cpuThrottle !== 1) await page.send("Emulation.setCPUThrottlingRate", { rate: cpuThrottle });
    await page.send("Page.navigate", { url: origin + "/#/queue" });
    await waitForProbe(page);
    asset = await call<{ asset: string }>(page, "ready(" + args(saved.length, catalogue.length) + ")").then((r) => r.asset);
    say("console asset " + asset + ", catalogue " + catalogue.length + " tracks");
    for (const n of lengths(catalogue.length)) series.push(...(await measureLength(page, known, catalogue, n, runs, abort)));
  } catch (e) {
    failure = e;
  } finally {
    await browser.close();
    Deno.removeSignalListener("SIGINT", onInt);
  }
  if (series.length) {
    const result: Result = { label, node, asset, cpuThrottle, at: new Date().toISOString(), series };
    const file = outDir + "/upnext-" + label + "-" + stamp + (failure ? "-partial" : "") + ".json";
    await Deno.writeTextFile(file, JSON.stringify(result, null, 1));
    console.log(table(result));
    say("samples in " + file);
  }
  await restore(origin, saved, known, player.state, savedFile);
  if (failure) throw failure;
}

/** Load the page and install the probe once the console's app.js is in it. */
async function waitForProbe(page: Page): Promise<void> {
  for (let i = 0; i < 100; i++) {
    const has = await page.evaluate<boolean>('!!document.querySelector(\'script[type="module"][src*="/js/app.js"]\') && document.readyState === "complete"').catch(() => false);
    if (has) {
      await page.evaluate("(" + String(installProbe) + ")()");
      return;
    }
    await new Promise((r) => setTimeout(r, 200));
  }
  throw new Error("the console's page did not load in 20 s");
}

/** Put the saved Up next back, from the queue last installed, and check that the node holds it and plays as before. */
async function restore(origin: string, saved: Hash[], known: Known, state: string, savedFile: string): Promise<void> {
  try {
    if (!sameQueue(known.queue, saved)) await postEdit(origin, restoreEdit(saved, known.queue));
    const after = await getJson<PlayerAnswer>(origin + "/api/player");
    if (!sameQueue(after.queue, saved)) throw new Error("the node's Up next differs from the saved one");
    if (after.state !== state) throw new Error("the player is " + after.state + ", it was " + state);
    say("Up next restored (" + saved.length + " rows), player " + after.state);
  } catch (e) {
    throw new Error("RESTORE FAILED: " + (e instanceof Error ? e.message : e) + "\n  the saved Up next is in " + savedFile + "\n  the harness last set " + known.queue.length + " rows");
  }
}

function option(argv: string[], name: string, fallback: number): number {
  const i = argv.indexOf(name);
  if (i < 0) return fallback;
  const v = Number(argv[i + 1]);
  if (!(v > 0)) throw new Error(name + " needs a positive number");
  return v;
}

async function main(argv: string[]): Promise<void> {
  const [cmd, ...rest] = argv;
  if (cmd === "measure" && rest.length >= 3) {
    const [node, label, outDir] = rest;
    if (!/^[A-Za-z0-9._-]+$/.test(label)) throw new Error("the label is a file name part: letters, digits, '.', '_' and '-'");
    return measure(node, label, outDir, option(rest, "--runs", RUNS), option(rest, "--cpu-throttle", 1));
  }
  if (cmd === "compare" && rest.length === 2) {
    const [a, b] = await Promise.all(rest.map(async (f) => JSON.parse(await Deno.readTextFile(f)) as Result));
    console.log(compare(a, b));
    return;
  }
  throw new Error("usage: upnext.ts measure <node> <label> <outDir> [--runs N] [--cpu-throttle X] | compare <a.json> <b.json>");
}

if (import.meta.main) {
  try {
    await main(Deno.args);
  } catch (e) {
    say(e instanceof Error ? e.message : String(e));
    Deno.exit(1);
  }
}

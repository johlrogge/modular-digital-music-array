// What every console measurement's run (#274: run.ts for Up next, libraryRun.ts for the library)
// shares: its time, the bound on each call, the requests to the node, and the rule that says
// whether a sample holds a draw; and the whole run of a measurement that writes nothing on the node
// (readOnlyRun: the workbench's, the grids'). Tested in memory with a fake clock and a fake node.
import type { ApiTrack } from "./libraryPlan.ts";
import { type PlayerAnswer, playbackRefusals, productionRefusal } from "./refusals.ts";
import type { Result, Series } from "./results.ts";

/** The run's time: what time it is, a wait, and a timer that can be cancelled. All in ms. */
export interface Clock {
  now(): number;
  sleep(ms: number): Promise<void>;
  /** Run `fn` after `ms`; the function returned cancels it. */
  timer(ms: number, fn: () => void): () => void;
}

/** The real clock. */
export const realClock: Clock = {
  now: () => Date.now(),
  sleep: (ms) => new Promise((r) => setTimeout(r, ms)),
  timer: (ms, fn) => {
    const t = setTimeout(fn, ms);
    return () => clearTimeout(t);
  },
};

/**
 * `p`, unless `ms` pass first (a throw naming `what`) or `signal` aborts first ("interrupted"). What
 * `p` was doing is not stopped, only no longer waited for: the browser is closed after, and the
 * restore starts from what the node holds.
 */
export function within<T>(p: Promise<T>, what: string, ms: number, clock: Clock, signal?: AbortSignal): Promise<T> {
  if (signal?.aborted) return Promise.reject(new Error("interrupted"));
  return new Promise<T>((resolve, reject) => {
    let over = false;
    const finish = (settle: () => void) => {
      if (over) return;
      over = true;
      cancel();
      signal?.removeEventListener("abort", onAbort);
      settle();
    };
    const cancel = clock.timer(ms, () => finish(() => reject(new Error(what + " took over " + ms / 1000 + " s"))));
    const onAbort = () => finish(() => reject(new Error("interrupted")));
    signal?.addEventListener("abort", onAbort);
    p.then(
      (v) => finish(() => resolve(v)),
      (e) => finish(() => reject(e)),
    );
  });
}

export const message = (e: unknown): string => (e instanceof Error ? e.message : String(e));

/** What each call of a driver is, as a timeout's message names it: words, or words made from its arguments. Every method has one. */
export type Calls<D> = { [K in keyof D]: D[K] extends (...a: infer A) => Promise<unknown> ? string | ((...a: A) => string) : never };

/** What bounds a driver's calls: the timeout, the clock, and Ctrl-C. */
export interface Bounds {
  callTimeoutMs: number;
  clock: Clock;
  signal?: AbortSignal;
}

/** `d`, each call bounded by the timeout and cut off by Ctrl-C (`within`), a timeout named as `calls` says. */
export function bounded<D extends object>(at: Bounds, d: D, calls: Calls<D>): D {
  const out: Record<string, unknown> = {};
  for (const k of Object.keys(calls) as (keyof D & string)[]) {
    const name = calls[k] as string | ((...a: unknown[]) => string);
    const call = d[k] as unknown as (...a: unknown[]) => Promise<unknown>;
    out[k] = (...a: unknown[]) => within(call.apply(d, a), typeof name === "string" ? name : name(...a), at.callTimeoutMs, at.clock, at.signal);
  }
  return out as D;
}

/** Where the node answers and how long a request to it may take. */
export interface NodeAt {
  origin: string;
  callTimeoutMs: number;
  clock: Clock;
}

// Requests to the node are bounded by the timeout but not cut off by Ctrl-C: the restore makes them after it.
export function getJson<T>(at: NodeAt, path: string): Promise<T> {
  const get = async () => {
    const res = await fetch(at.origin + path);
    const text = await res.text();
    if (!res.ok) throw new Error("GET " + path + ": " + res.status + " " + text.slice(0, 300));
    return JSON.parse(text) as T;
  };
  return within(get(), "GET " + path, at.callTimeoutMs, at.clock);
}

/** POST `body` as JSON to `path`: the answer's body, or a throw with the node's status and words (`what` names the call). */
export function postJson<T>(at: NodeAt, path: string, body: unknown, what: string): Promise<T> {
  const post = async () => {
    const res = await fetch(at.origin + path, { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify(body) });
    const text = await res.text();
    if (!res.ok) throw new Error("the node refused " + what + ": " + res.status + " " + text.slice(0, 300));
    return (text ? JSON.parse(text) : null) as T;
  };
  return within(post(), "POST " + path, at.callTimeoutMs, at.clock);
}

/**
 * What one sample gave: how long, whether its call changed the target, whether a frame callback it
 * asked for ran, and for a draw whether the target's first row was there.
 */
export type Sampled = { ms: number | null; changed: boolean | null; framed: boolean | null; drew?: boolean };

/** What a target's plan says of a scenario's samples. */
export interface SampleRule {
  /** The target, as the messages name it. */
  name: string;
  /** What its rows are, as "drew no … row" says it ("Up next", "library"). */
  rows: string;
  /** It may leave the target's DOM as it was, if a frame callback ran in it (utsikt's draw). */
  mayStayUnchanged: boolean;
  /** It may change nothing and run no frame callback either: judged against the frame budget alone. */
  mayDrawNothing: boolean;
}

/**
 * The sample's time, or a throw naming the sample (`name`, sampleName): a call that was not timed,
 * a draw that left no row, or a call that changed nothing in its target where the rule says it
 * must: such a sample holds no draw of the target, so it is never kept, and never dropped either.
 */
export function judged(s: Sampled, rule: SampleRule, name: string): number {
  if (s.ms === null) throw new Error(name + " landed but was not timed");
  if (s.drew === false) throw new Error(name + " drew no " + rule.rows + " row");
  if (rule.mayDrawNothing) return s.ms;
  if (!s.changed && !rule.mayStayUnchanged) {
    throw new Error(name + " changed nothing in " + rule.name + ": its call gave no DOM mutation there, so the sample holds no draw of it");
  }
  // A sample that may change nothing must still show that its redraw ran: a frame callback (utsikt's draw).
  if (!s.changed && !s.framed) {
    throw new Error(name + " changed nothing in " + rule.name + " and ran no frame callback: nothing shows that its redraw ran, so the sample holds no draw of it");
  }
  return s.ms;
}

/** How many samples a scenario takes and keeps, and Ctrl-C. */
export interface Runs {
  warmups: number;
  runs: number;
  signal: AbortSignal;
}

/**
 * One scenario's samples: the warm-ups, then the runs, each `once(r)` judged by `rule` (a throw
 * named by `name(r)` ends the scenario) and the page quiet (`calm`) before the next. The kept times
 * in ms, and how many of the kept samples changed the target's DOM.
 */
export async function sampled(at: Runs, calm: () => Promise<void>, rule: SampleRule, name: (r: number) => string, once: (r: number) => Promise<Sampled>): Promise<{ ms: number[]; changed: number }> {
  const ms: number[] = [];
  let changed = 0;
  for (let r = 0; r < at.warmups + at.runs; r++) {
    if (at.signal.aborted) throw new Error("interrupted");
    const s = await once(r);
    const v = judged(s, rule, name(r));
    if (r >= at.warmups) {
      ms.push(v);
      if (s.changed) changed++;
    }
    await calm();
  }
  return { ms, changed };
}

/* ------------------------------------------------------------ a run that writes nothing on the node */

/** What a read-only measurement's run is given: the node, the page, the files, the log, Ctrl-C and the time. */
export interface ReadOnlyEnv<D> {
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
  open(origin: string): Promise<{ driver: D; close(): Promise<void> }>;
  save(name: string, text: string): Promise<string>;
  log(line: string): void;
  signal: AbortSignal;
  callTimeoutMs: number;
  clock: Clock;
  stamp: string;
}

/** A read-only run, as saved: the samples, the node's own track count, and what the served data is. */
export interface ReadOnlyResult<Se extends Series> extends Result<Se> {
  realTracks: number;
  synthetic: string;
}

/** What a read-only harness gives the run: its name, its page's calls, what it serves, its steps and how one is measured. */
export interface ReadOnlyHarness<D, St, Se extends Series> {
  /** The saved file's first word ("workbench", "grids"). */
  name: string;
  /** Every driver call, as a timeout names it. */
  calls: Calls<D>;
  /** Said before the page opens: what is served to the browser, and that nothing is written on the node. */
  says: string;
  /** What the saved result says of the served data. */
  synthetic: string;
  /** The steps, from the node's own track count. */
  steps(realCount: number): St[];
  /** A step, as "stopped before …" names it. */
  where(step: St): string;
  /** Measure one step on the page (its calls bounded), each scenario's samples added to `series` as it ends. */
  measure(page: D, real: ApiTrack[], step: St, series: Se[]): Promise<void>;
}

/** Why production is refused (refusals.ts productionRefusal) by a run that writes nothing. */
const READ_ONLY_PRODUCTION_WHY = "the console measurements run only on a test node such as mdma-stage2.local";

/**
 * A measurement that only reads the node (its player and catalogue): refuse production before the
 * node is asked anything, refuse a playing node or a catalogue of fewer than two tracks before a page
 * opens, then measure each step, the player checked again before each. The result is saved (partial
 * when a step failed, with the samples before it), or a throw. Nothing to put back.
 */
export async function readOnlyRun<D extends { ready(catalogueLength: number): Promise<string> }, St, Se extends Series>(
  env: ReadOnlyEnv<D>,
  h: ReadOnlyHarness<D, St, Se>,
): Promise<ReadOnlyResult<Se> | null> {
  const production = productionRefusal(env.node, env.address, env.productionNames, READ_ONLY_PRODUCTION_WHY);
  if (production) throw new Error("not measuring on " + env.node + ": " + production);
  const at = { ...env, origin: await env.connect() };
  const player = () => getJson<PlayerAnswer>(at, "/api/player");
  const before = await player();
  const real = await getJson<ApiTrack[]>(at, "/api/tracks");
  const no = playbackRefusals(before);
  if (real.length < 2) no.push("the catalogue needs two tracks");
  if (no.length) throw new Error("not measuring on " + env.node + ":\n  " + no.join("\n  "));
  env.log(h.says);

  const series: Se[] = [];
  let asset = "unknown";
  let failure: unknown = null;
  let browser: { driver: D; close(): Promise<void> } | null = null;
  try {
    browser = await within(env.open(at.origin), "opening the console's page", env.callTimeoutMs, env.clock, env.signal);
    const page = bounded(env, browser.driver, h.calls);
    asset = await page.ready(real.length);
    env.log("console asset " + asset + ", catalogue " + real.length + " tracks");
    for (const step of h.steps(real.length)) {
      const now = playbackRefusals(await player());
      if (now.length) throw new Error("stopped before " + h.where(step) + ": " + now.join("; "));
      await h.measure(page, real, step, series);
    }
  } catch (e) {
    failure = e;
  } finally {
    if (browser) await browser.close();
  }

  let result: ReadOnlyResult<Se> | null = null;
  if (series.length) {
    result = { label: env.label, node: env.node, asset, cpuThrottle: env.cpuThrottle, at: new Date().toISOString(), realTracks: real.length, synthetic: h.synthetic, series };
    const file = await env.save(h.name + "-" + env.label + "-" + env.stamp + (failure ? "-partial" : "") + ".json", JSON.stringify(result, null, 1));
    env.log("samples in " + file);
  }
  if (failure) throw failure;
  return result;
}

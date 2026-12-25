// One measurement of a node's Up next (#274): connect, refuse, save, measure, restore.
// The node is spoken to over HTTP (the global fetch, at the origin `connect` gives: the node's
// address from the ssh config, address.ts); the page through a `Driver` (upnext.ts drives the
// console's page in headless Chromium; the tests drive a stub). Files, the log and Ctrl-C come in through `Env`, so the whole run is tested in memory.
import type { Drawn, EditAnswer } from "./probe.ts";
import {
  altMoves,
  fill,
  type Hash,
  lengths,
  oneRowEdits,
  oneRowTarget,
  playbackRefusals,
  type PlayerAnswer,
  PLANS,
  refusals,
  type DrawnRow,
  type Edit,
  lateEdit,
  missedEdit,
  restoreFrom,
  type Result,
  sameQueue,
  sampleName,
  type Scenario,
  type Series,
  type Target,
  TARGETS,
} from "./upnextPlan.ts";

/**
 * The console's page, as the run uses it. Every edit goes through the console's own
 * actions.editQueue. Each sample ends once its target has drawn (probe.ts): it says whether its
 * call changed the target (`changed`), and the run decides what that means (PLANS).
 */
export interface Driver {
  /** Wait until the page holds the catalogue and Up next; the console's asset tag. */
  ready(queueLength: number, catalogueLength: number): Promise<string>;
  /**
   * Put the page where `target` is measured (PLANS[target].place), and measure it from now on; a
   * throw if it is not there. What it did that a user would not (null: nothing), for the log.
   */
  show(target: Target): Promise<string | null>;
  /** An edit, not timed (a fill). */
  edit(expect: Hash[], next: Hash[]): Promise<EditAnswer>;
  /** An edit, timed from its answer until the target has drawn it. */
  timedEdit(expect: Hash[], next: Hash[]): Promise<EditAnswer>;
  /** Alt+`key` on the target's row at `at`, timed as an edit. */
  altMove(at: number, key: "ArrowUp" | "ArrowDown"): Promise<EditAnswer>;
  firstDraw(): Promise<Drawn>;
  noChange(): Promise<Drawn>;
  /** Wait until nothing the last sample started is still under way. */
  calm(): Promise<void>;
  /** The rows the shown target draws: their Up next index and track. */
  drawnRows(): Promise<DrawnRow[]>;
}

export interface Env {
  /**
   * The origin the node's console answers at ("http://<address>", address.ts; the tests: "", for the
   * fake node's paths); a throw if it does not answer. Asked first, before anything is saved or edited.
   */
  connect(): Promise<string>;
  /** The node's name: the identity in the files and the messages, never an address. */
  node: string;
  label: string;
  cpuThrottle: number;
  runs: number;
  warmups: number;
  /** Open the console's page at `origin`; `close` stops the browser. */
  open(origin: string): Promise<{ driver: Driver; close(): Promise<void> }>;
  /** Write `text` to the file `name` in the output directory; its path. */
  save(name: string, text: string): Promise<string>;
  log(line: string): void;
  /** Aborted by Ctrl-C: the page call under way is cut off and the run goes on to the restore. */
  signal: AbortSignal;
  /** The longest a page call or a request to the node may take before the run gives up on it and restores. */
  callTimeoutMs: number;
  /** How long the restore watches for an edit the run cut off to land late (waitForLateEdit). */
  lateEditMs: number;
  /** Time, for the timeouts and the watch: the real one in upnext.ts, a fake one in the tests. */
  clock: Clock;
  stamp: string;
}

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

/** The driver, each call bounded by the timeout and cut off by Ctrl-C. */
function bounded(env: Env, d: Driver): Driver {
  const b = <T>(what: string, p: () => Promise<T>) => within(p(), what, env.callTimeoutMs, env.clock, env.signal);
  return {
    ready: (q, c) => b("waiting for the page", () => d.ready(q, c)),
    show: (t) => b("showing " + PLANS[t].name, () => d.show(t)),
    edit: (e, n) => b("an edit", () => d.edit(e, n)),
    timedEdit: (e, n) => b("a timed edit", () => d.timedEdit(e, n)),
    altMove: (at, key) => b("an Alt-move", () => d.altMove(at, key)),
    firstDraw: () => b("a first draw", () => d.firstDraw()),
    noChange: () => b("a no-change redraw", () => d.noChange()),
    calm: () => b("waiting for the page to go quiet", () => d.calm()),
    drawnRows: () => b("reading the drawn rows", () => d.drawnRows()),
  };
}

// Requests to the node are bounded by the timeout but not cut off by Ctrl-C: the restore makes them after it.
function getJson<T>(env: Reached, path: string): Promise<T> {
  const get = async () => {
    const res = await fetch(env.origin + path);
    const text = await res.text();
    if (!res.ok) throw new Error("GET " + path + ": " + res.status + " " + text.slice(0, 300));
    return JSON.parse(text) as T;
  };
  return within(get(), "GET " + path, env.callTimeoutMs, env.clock);
}

const player = (env: Reached) => getJson<PlayerAnswer>(env, "/api/player");

/** POST an edit from here, not through the page (the restore must work without the browser). */
function postEdit(env: Reached, expect: Hash[], next: Hash[]): Promise<void> {
  const post = async () => {
    const res = await fetch(env.origin + "/api/queue/edit", {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ expect, queue: next }),
    });
    if (!res.ok) throw new Error("the node refused the edit: " + res.status + " " + (await res.text()).slice(0, 300));
  };
  return within(post(), "POST /api/queue/edit", env.callTimeoutMs, env.clock);
}

/** The queue the node holds as the harness set it, and the edit under way (null: none). */
interface Known {
  queue: Hash[];
  pending: Edit | null;
}

const message = (e: unknown) => (e instanceof Error ? e.message : String(e));

/** The run's environment once the node is reached: `origin` is where it answers. */
type Reached = Env & { origin: string };

/** Measure `env.node`: the samples, or a throw after the queue was put back (or after saying it could not be). */
export async function measureNode(env: Env): Promise<Result | null> {
  return measureReached({ ...env, origin: await env.connect() });
}

async function measureReached(env: Reached): Promise<Result | null> {
  const before = await player(env);
  const catalogue = (await getJson<{ hash?: string }[]>(env, "/api/tracks")).flatMap((t) => (t.hash ? [t.hash] : []));
  const no = refusals(before, catalogue);
  if (no.length) throw new Error("not measuring on " + env.node + ":\n  " + no.join("\n  "));
  const saved = before.queue.slice();
  const savedFile = await env.save("saved-queue-" + env.stamp + ".json", JSON.stringify({ node: env.node, state: before.state, queue: saved }, null, 1));
  env.log("saved Up next (" + saved.length + " rows, " + before.state + ") to " + savedFile);

  const known: Known = { queue: saved, pending: null };
  const series: Series[] = [];
  let asset = "unknown";
  let failure: unknown = null;
  let browser: { driver: Driver; close(): Promise<void> } | null = null;
  try {
    // A browser that never opens is the caller's to close (upnext.ts closes the one it started on every exit).
    browser = await within(env.open(env.origin), "opening the console's page", env.callTimeoutMs, env.clock, env.signal);
    const page = bounded(env, browser.driver);
    asset = await page.ready(saved.length, catalogue.length);
    env.log("console asset " + asset + ", catalogue " + catalogue.length + " tracks");
    sayNotApplicable(env);
    for (const n of lengths(catalogue.length)) {
      const now = playbackRefusals(await player(env));
      if (now.length) throw new Error("stopped before " + n + " rows: " + now.join("; "));
      await measureLength(env, page, known, catalogue, n, series);
    }
  } catch (e) {
    failure = e;
  } finally {
    if (browser) await browser.close();
  }

  let result: Result | null = null;
  if (series.length) {
    result = { label: env.label, node: env.node, asset, cpuThrottle: env.cpuThrottle, at: new Date().toISOString(), series };
    const file = await env.save("upnext-" + env.label + "-" + env.stamp + (failure ? "-partial" : "") + ".json", JSON.stringify(result, null, 1));
    env.log("samples in " + file);
  }
  try {
    await restore(env, saved, known, before.state, savedFile);
  } catch (e) {
    if (failure) env.log("the measurement failed first: " + message(failure));
    throw e;
  }
  if (failure) throw failure;
  return result;
}

/** An edit through the page that must land: the page's queue afterwards is `edit.next`, else it throws. While it is under way, it is `known.pending`. */
async function through(known: Known, edit: Edit, what: string, go: () => Promise<EditAnswer>): Promise<EditAnswer> {
  known.pending = edit;
  // Kept pending when it fails: a failed answer (a 502 after the node replaced the queue) may hide an edit that landed.
  const a = await go();
  const missed = missedEdit(a.ok, a.queue, edit);
  if (missed) throw new Error(what + " did not land: " + missed);
  known.queue = edit.next;
  known.pending = null;
  return a;
}

/**
 * What one sample gave: how long, whether its call changed the target, whether a frame callback it
 * asked for ran, and for a draw whether Up next's first row was there.
 */
type Sampled = { ms: number | null; changed: boolean | null; framed: boolean | null; drew?: boolean };

/**
 * The sample's time, or a throw naming the sample (`name`, sampleName): an edit that was not timed,
 * a draw that left no Up next row, or a call that changed nothing in its target where the plan says
 * it must (PLANS[target].mayStayUnchanged): such a sample holds no draw of the target, so it is never
 * kept, and never dropped either.
 */
function sampled(s: Sampled, target: Target, scenario: Scenario, name: string): number {
  if (s.ms === null) throw new Error(name + " landed but was not timed");
  if (s.drew === false) throw new Error(name + " drew no Up next row");
  if (!s.changed && !PLANS[target].mayStayUnchanged.includes(scenario)) {
    throw new Error(name + " changed nothing in " + PLANS[target].name + ": its call gave no DOM mutation there, so the sample holds no draw of it");
  }
  // A sample that may change nothing must still show that its redraw ran: a frame callback (utsikt's draw).
  if (!s.changed && !s.framed) {
    throw new Error(name + " changed nothing in " + PLANS[target].name + " and ran no frame callback: nothing shows that its redraw ran, so the sample holds no draw of it");
  }
  return s.ms;
}

/** Say once, before the first length, which scenarios a target leaves out and why. */
function sayNotApplicable(env: Env): void {
  for (const target of TARGETS) {
    for (const [scenario, why] of Object.entries(PLANS[target].notApplicable)) env.log(target + " " + scenario + ": not measured: " + why);
  }
}

/** Measure every target's scenarios at `n` rows, each one's samples added to `series` as it ends: a failure later keeps them (the partial file). */
async function measureLength(env: Reached, page: Driver, known: Known, catalogue: Hash[], n: number, series: Series[]): Promise<void> {
  const base = fill(catalogue, n);
  env.log("Up next: " + n + " rows");
  const filling = { expect: known.queue, next: base };
  await through(known, filling, "the fill to " + n, () => page.edit(filling.expect, filling.next));
  await page.calm();
  // The edits of each target start from the fill: an odd count of one-row changes or Alt-moves leaves Up next changed.
  const toBase = async () => {
    if (sameQueue(known.queue, base)) return;
    const back = { expect: known.queue, next: base };
    await through(known, back, "the return to the fill", () => page.edit(back.expect, back.next));
    await page.calm();
  };
  const total = env.warmups + env.runs;
  const moves = altMoves(base, total);
  for (const target of TARGETS) {
    const plan = PLANS[target];
    const note = await page.show(target);
    if (note) env.log("  " + target + ": " + note);
    await page.calm();
    const run = async (scenario: Scenario, once: (r: number) => Promise<Sampled>) => {
      const ms: number[] = [];
      for (let r = 0; r < total; r++) {
        if (env.signal.aborted) throw new Error("interrupted");
        const v = sampled(await once(r), target, scenario, sampleName(target, scenario, r, env.warmups, env.runs));
        if (r >= env.warmups) ms.push(v);
        await page.calm();
      }
      series.push({ target, rows: n, scenario, ms });
      env.log("  " + target + " " + scenario + " done");
    };
    for (const scenario of plan.scenarios) {
      if (scenario === "first-draw") await run(scenario, () => page.firstDraw());
      else if (scenario === "no-change") await run(scenario, () => page.noChange());
      else if (scenario === "one-row") {
        await toBase();
        // A row the target draws of the fill, as the page shows it now (oneRowTarget).
        const { at, other } = oneRowTarget(base, await page.drawnRows(), catalogue, plan.name);
        const edits = oneRowEdits(base, at, other, total);
        await run(scenario, (r) => through(known, edits[r], "one-row change " + r, () => page.timedEdit(edits[r].expect, edits[r].next)));
      } else if (scenario === "alt-move") {
        await toBase();
        await run(scenario, (r) => {
          const m = moves[r];
          return through(known, m, "Alt+" + m.key + " on row " + m.at, () => page.altMove(m.at, m.key));
        });
      }
    }
  }
}

/**
 * An edit the run cut off (Ctrl-C, a timeout, a page that went away) may still land: the browser is
 * closed by now, but the request may already be with the node, which finishes it. Watch the node's
 * queue for `env.lateEditMs`: once it is the edit's `next`, the edit landed and the restore starts
 * from it; while it is the edit's `expect`, it has not (yet); anything else is someone else's change,
 * and the restore fails. upnext.ts makes the window longer than the call timeout, the longest the
 * run ever waited for an edit that did land.
 */
async function waitForLateEdit(env: Reached, known: Known, pending: Edit): Promise<void> {
  env.log("an edit was cut off: watching Up next for " + env.lateEditMs / 1000 + " s in case it still lands");
  const end = env.clock.now() + env.lateEditMs;
  for (;;) {
    const verdict = lateEdit((await player(env)).queue, pending);
    if (verdict === "other") throw new Error("Up next changed to neither the cut-off edit's queue nor the one before it");
    if (verdict === "landed") {
      env.log("the cut-off edit landed");
      known.queue = pending.next;
      break;
    }
    if (env.clock.now() >= end) break;
    await env.clock.sleep(Math.min(LATE_POLL_MS, env.lateEditMs));
  }
  known.pending = null;
}

const LATE_POLL_MS = 250;

/** Put the saved Up next back from what the node holds now, and check that it holds it and plays as before. */
async function restore(env: Reached, saved: Hash[], known: Known, state: string, savedFile: string): Promise<void> {
  const failed = (why: string) => new Error("RESTORE FAILED: " + why + "\n  the saved Up next is in " + savedFile + "\n  the harness last set " + known.queue.length + " rows");
  let after: PlayerAnswer;
  try {
    if (known.pending) await waitForLateEdit(env, known, known.pending);
    const live = (await player(env)).queue;
    const edit = restoreFrom(saved, live, known.queue);
    if (edit) await postEdit(env, edit.expect, edit.next);
    after = await player(env);
    if (!sameQueue(after.queue, saved)) throw new Error("the node's Up next differs from the saved one");
  } catch (e) {
    throw failed(message(e));
  }
  // The harness only edits Up next; a player that changed did so from elsewhere, but it is said, never passed over.
  if (after.state !== state) throw new Error("Up next is restored (" + saved.length + " rows), but the player is " + after.state + "; it was " + state);
  env.log("Up next restored (" + saved.length + " rows), player " + after.state);
}

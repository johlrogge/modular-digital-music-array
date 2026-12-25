/// <reference lib="deno.ns" />
// The Up next measurement's run (measure/run.ts) against a fake node and a stubbed page: it refuses,
// saves, measures and puts the queue back, also when Ctrl-C comes mid-edit or cuts off a hung call, when a call times out, when an edit landed
// that the harness never heard back from, and when the node will not take the restore. The node's
// origin (its address from the ssh config, address.ts) is asked for before anything else.
import { assertEquals, fakeNode } from "./fakeNode.ts";
import type { Drawn, EditAnswer } from "../measure/probe.ts";
import { type Driver, type Env, measureNode } from "../measure/run.ts";
import type { DrawnRow, Hash, Scenario, Target } from "../measure/upnextPlan.ts";

const CATALOGUE = ["a", "b", "c", "d"];
const SAVED = ["c", "a", "c"];
const same = (a: Hash[], b: Hash[]) => JSON.stringify(a) === JSON.stringify(b);

/** A node whose GET /api/player and POST /api/queue/edit behave as the console's: an edit lands only on the queue it expects. */
function queueNode(state = "paused") {
  const node = fakeNode({ "GET /api/tracks": { status: 200, body: CATALOGUE.map((hash) => ({ hash })) } });
  const live = { state, queue: SAVED.slice(), preview: null as unknown, refuse: false };
  Object.defineProperty(node.answers, "GET /api/player", { get: () => ({ status: 200, body: { state: live.state, now: null, queue: live.queue, preview: live.preview } }) });
  Object.defineProperty(node.answers, "POST /api/queue/edit", {
    get: () => {
      const body = node.sent[node.sent.length - 1].body as { expect: Hash[]; queue: Hash[] };
      if (live.refuse || !same(body.expect, live.queue)) return { status: 409, body: { error: "stale", queue: live.queue } };
      const previous = live.queue;
      live.queue = body.queue;
      return { status: 200, body: { queue: live.queue, previous } };
    },
  });
  return { node, live };
}

type Hooks = {
  onEdit?: (n: number, next: Hash[]) => void;
  afterEdit?: (n: number) => void;
  /** Whether edit `n` hangs once the node has taken it: the page never answers. */
  hangAfterEdit?: (n: number) => boolean;
  /** For edit `n`, the ms (on the fake clock) after which its request reaches the node (Infinity: never); the page never answers it. */
  lateEdit?: (n: number) => number | undefined;
  /** Whether draw `n` (first draws and no-change redraws, counted together) hangs. */
  hangDraw?: (n: number) => boolean;
  drew?: () => boolean;
  /** Whether a sample of `scenario` on `target` changed the target's DOM (default: it did). */
  changed?: (target: Target, scenario: Scenario) => boolean;
  /** Whether a watched frame callback ran in a sample of `scenario` on `target` (default: one did). */
  framed?: (target: Target, scenario: Scenario) => boolean;
  /** Why the page cannot show `target`, or undefined when it can. */
  cannotShow?: (target: Target) => string | undefined;
  /** What the page says it did to show `target` (a note for the log), or nothing. */
  showNote?: (target: Target) => string | null;
  /**
   * For Alt-move `n`, the ms (on the fake clock) after which the node replaces Up next with it: the
   * page has its answer by then, a refusal (a 502: the console gave up on playback's answer), and
   * its Up next is as it was. The probe answers that as not taken.
   */
  refusedAltMoveLands?: (n: number) => number | undefined;
  onCalm?: (n: number) => void;
  /** The rows the page draws of `queue` on `target` (default: the first 60, a page of the panel's). */
  drawn?: (target: Target, queue: Hash[]) => DrawnRow[];
};
const never = <T>() => new Promise<T>(() => {});

/**
 * The run's clock, faked: time moves only when the run sleeps (the watch for a late edit), and what
 * `at` schedules happens then. A timeout fires only when the test calls `fireTimeouts`. No real wait.
 */
function fakeClock() {
  let now = 0;
  const events: { at: number; fn: () => void }[] = [];
  const timeouts = new Set<() => void>();
  return {
    now: () => now,
    async sleep(ms: number) {
      now += ms;
      for (const e of events.filter((e) => e.at <= now).sort((a, b) => a.at - b.at)) {
        events.splice(events.indexOf(e), 1);
        e.fn();
      }
    },
    timer(_ms: number, fn: () => void) {
      const t = () => fn();
      timeouts.add(t);
      return () => void timeouts.delete(t);
    },
    /** Make `fn` happen once the run has slept `ms` from now. */
    at: (ms: number, fn: () => void) => void events.push({ at: now + ms, fn }),
    fireTimeouts() {
      for (const t of [...timeouts]) {
        timeouts.delete(t);
        t();
      }
    },
  };
}
type FakeClock = ReturnType<typeof fakeClock>;

/** A page that keeps its own copy of Up next and edits through the node, as the console does. Samples count up from 1. */
function stubPage(hooks: Hooks = {}, clock: FakeClock = fakeClock()) {
  let queue = SAVED.slice();
  let edits = 0;
  let calms = 0;
  let tick = 0;
  let shown: Target | null = null;
  const shows: Target[] = [];
  /** Each one-row change: the target shown, the rows it changed, and the rows drawn when it was chosen. */
  const oneRows: { target: Target; changed: number[]; drawn: number[] }[] = [];
  let drawnNow: number[] = [];
  const changed = (scenario: Scenario) => {
    if (!shown) throw new Error("a sample before any target was shown");
    return hooks.changed ? hooks.changed(shown, scenario) : true;
  };
  const framed = (scenario: Scenario) => (hooks.framed ? hooks.framed(shown!, scenario) : true);
  const post = async (expect: Hash[], next: Hash[], timed: Scenario | null): Promise<EditAnswer> => {
    if (!same(queue, expect)) throw new Error("the page's Up next is not the one the edit expects");
    const n = ++edits;
    if (timed === "one-row") oneRows.push({ target: shown!, changed: next.flatMap((h, i) => (h !== expect[i] ? [i] : [])), drawn: drawnNow });
    hooks.onEdit?.(n, next);
    const late = hooks.lateEdit?.(n);
    if (late !== undefined) {
      // The request reaches the node only after `late` ms, and the page never hears back.
      if (late !== Infinity) clock.at(late, () => void fetch("/api/queue/edit", { method: "POST", body: JSON.stringify({ expect, queue: next }) }));
      return never();
    }
    const res = await fetch("/api/queue/edit", { method: "POST", body: JSON.stringify({ expect, queue: next }) });
    hooks.afterEdit?.(n);
    if (hooks.hangAfterEdit?.(n)) return never();
    const body = JSON.parse(await res.text());
    queue = body.queue;
    const answered = res.ok && timed !== null;
    return { ok: res.ok, queue: queue.slice(), ms: answered ? ++tick : null, changed: answered ? changed(timed) : null, framed: answered ? framed(timed) : null };
  };
  let altMoves = 0;
  let draws = 0;
  const draw = (scenario: Scenario): Promise<Drawn> =>
    hooks.hangDraw?.(++draws) ? never() : Promise.resolve({ ms: ++tick, drew: hooks.drew ? hooks.drew() : true, changed: changed(scenario), framed: framed(scenario) });
  const driver: Driver = {
    ready: async () => "stub01",
    show: async (target) => {
      const no = hooks.cannotShow?.(target);
      if (no) throw new Error(no);
      shown = target;
      shows.push(target);
      return hooks.showNote?.(target) ?? null;
    },
    edit: (e, n) => post(e, n, null),
    timedEdit: (e, n) => post(e, n, "one-row"),
    altMove: (at, key) => {
      const to = key === "ArrowUp" ? at - 1 : at + 1;
      const next = queue.slice();
      [next[at], next[to]] = [next[to], next[at]];
      const lands = hooks.refusedAltMoveLands?.(++altMoves);
      if (lands === undefined) return post(queue, next, "alt-move");
      const expect = queue.slice();
      clock.at(lands, () => void fetch("/api/queue/edit", { method: "POST", body: JSON.stringify({ expect, queue: next }) }));
      return Promise.resolve({ ok: false, queue: queue.slice(), ms: null, changed: null, framed: null });
    },
    firstDraw: () => draw("first-draw"),
    noChange: () => draw("no-change"),
    calm: async () => hooks.onCalm?.(++calms),
    drawnRows: async () => {
      const rows = hooks.drawn ? hooks.drawn(shown!, queue) : queue.slice(0, 60).map((hash, at) => ({ at, hash }));
      drawnNow = rows.map((r) => r.at);
      return rows;
    },
  };
  const page = { driver, closed: false, opened: 0, origin: null as string | null, shows, oneRows };
  return page;
}

/** `sent`: the fake node's requests, for what the run had sent when it asked for the node's origin. */
function env(page: ReturnType<typeof stubPage>, over: Partial<Env> = {}, sent: unknown[] = []) {
  const files = new Map<string, string>();
  const log: string[] = [];
  const doneBy = () => ({ files: files.size, logs: log.length, requests: sent.length, pages: page.opened, pageClosed: page.closed });
  /** The connect: asked how many times, and what the run had done by then. */
  const connected = { times: 0, at: doneBy() };
  const e: Env = {
    connect: async () => {
      connected.times++;
      connected.at = doneBy();
      return "";
    },
    node: "fake.local",
    label: "dom",
    cpuThrottle: 1,
    runs: 2,
    warmups: 1,
    stamp: "T",
    signal: new AbortController().signal,
    callTimeoutMs: 10_000,
    lateEditMs: 100,
    clock: fakeClock(),
    log: (l) => log.push(l),
    save: async (name, text) => (files.set(name, text), "out/" + name),
    open: async (origin) => {
      page.opened++;
      page.origin = origin;
      return { driver: page.driver, close: async () => void (page.closed = true) };
    },
    ...over,
  };
  return { env: e, files, log, connected };
}

async function rejects(p: Promise<unknown>): Promise<string> {
  try {
    await p;
  } catch (e) {
    return e instanceof Error ? e.message : String(e);
  }
  throw new Error("expected a rejection");
}

Deno.test("a playing node is refused before anything is saved, opened or edited", async () => {
  const { node } = queueNode("playing");
  try {
    const page = stubPage();
    const { env: e, files, connected } = env(page);
    const why = await rejects(measureNode(e));
    assertEquals(why.includes("a track is playing"), true);
    assertEquals([files.size, page.opened, node.posts().length], [0, 0, 0]);
    assertEquals(connected.times, 1);
  } finally {
    node.restore();
  }
});

Deno.test("a run saves Up next first, measures every length and scenario without the warm-ups, and puts Up next back", async () => {
  const { node, live } = queueNode();
  try {
    const page = stubPage();
    const { env: e, files, log } = env(page);
    const result = await measureNode(e);
    assertEquals(JSON.parse(files.get("saved-queue-T.json")!).queue, SAVED);
    assertEquals([...files.keys()], ["saved-queue-T.json", "upnext-dom-T.json"]);
    const series = result!.series;
    // The panel open (no first draw: it is mounted once), then closed (no Alt-move: its rows are
    // hidden), then the view, each series naming its target.
    assertEquals(series.map((s) => s.target + " " + s.rows + " " + s.scenario).slice(0, 9), [
      "panel 4 no-change",
      "panel 4 one-row",
      "panel 4 alt-move",
      "closed-panel 4 no-change",
      "closed-panel 4 one-row",
      "view 4 first-draw",
      "view 4 no-change",
      "view 4 one-row",
      "view 4 alt-move",
    ]);
    assertEquals(series.length, 36); // 4, 60, 1,000 and 10,000 rows
    assertEquals(series[0].ms, [2, 3]); // the warm-up's 1 is discarded
    assertEquals(page.shows, Array.from({ length: 4 }, () => ["panel", "closed-panel", "view"]).flat());
    assertEquals(log.filter((l) => l.includes("panel first-draw: not measured: the panel is mounted once")).length, 2);
    assertEquals(log.filter((l) => l.startsWith("closed-panel alt-move: not measured: ")).length, 1);
    assertEquals(series.every((s) => s.ms.length === 2), true);
    assertEquals(result!.asset, "stub01");
    // Every edit changed the queue (an odd count of one-row changes is undone before the Alt-moves), and each one landed.
    const edits = node.posts().map((p) => p.body as { expect: Hash[]; queue: Hash[] });
    assertEquals(edits.every((b) => !same(b.expect, b.queue)), true);
    assertEquals(edits.every((b, i) => i === 0 || same(b.expect, edits[i - 1].queue)), true);
    assertEquals(live.queue, SAVED);
    assertEquals(page.closed, true);
    assertEquals(log[log.length - 1], "Up next restored (3 rows), player paused");
  } finally {
    node.restore();
  }
});

Deno.test("Ctrl-C as the fill to 60 is sent cuts it off, and Up next is put back from where it landed", async () => {
  const { node, live } = queueNode();
  try {
    const stop = new AbortController();
    // During the fill to 60: at 4 rows, the fill; the panel's 3 one-row changes, the way back, 3 Alt-moves; the closed
    // panel's way back and 3 one-row changes; the view's way back, 3 one-row changes, the way back and 3 Alt-moves.
    const page = stubPage({ onEdit: (n, next) => void (n === 21 && next.length === 60 && stop.abort()) });
    const { env: e, files } = env(page, { signal: stop.signal });
    assertEquals(await rejects(measureNode(e)), "interrupted");
    assertEquals(live.queue, SAVED);
    assertEquals(files.has("upnext-dom-T-partial.json"), true);
  } finally {
    node.restore();
  }
});

Deno.test("an edit that landed on the node but never answered the page is restored from", async () => {
  const { node, live } = queueNode();
  try {
    const page = stubPage({
      afterEdit: (n) => {
        if (n === 5) throw new Error("the page went away");
      },
    });
    const { env: e } = env(page);
    assertEquals(await rejects(measureNode(e)), "the page went away");
    assertEquals(live.queue, SAVED);
    const restore = node.posts()[node.posts().length - 1].body as { expect: Hash[]; queue: Hash[] };
    assertEquals(restore.queue, SAVED);
  } finally {
    node.restore();
  }
});

Deno.test("an Alt-move refused with a 502 that lands later says how Up next differs, keeps the samples so far, and is restored from where it landed", async () => {
  const { node, live } = queueNode();
  try {
    const clock = fakeClock();
    const page = stubPage({ refusedAltMoveLands: (n) => (n === 1 ? 20 : undefined) }, clock);
    const { env: e, files, log } = env(page, { lateEditMs: 300, clock });
    const why = await rejects(measureNode(e));
    // Not "has 4 rows, expected 4": what differs, and that it is still the queue from before.
    assertEquals(why, "Alt+ArrowUp on row 1 did not land: the node did not take it (no 2xx answer), the console's Up next (4 rows) is still the queue from before the edit: rows 0-1 hold a, b where b, a were expected");
    // The scenarios that ended at that length are in the partial file.
    const partial = JSON.parse(files.get("upnext-dom-T-partial.json")!) as { series: { target: string; rows: number; scenario: string }[] };
    assertEquals(partial.series.map((s) => s.target + " " + s.rows + " " + s.scenario), ["panel 4 no-change", "panel 4 one-row"]);
    assertEquals(log.includes("the cut-off edit landed"), true);
    assertEquals(live.queue, SAVED);
  } finally {
    node.restore();
  }
});

Deno.test("an Up next someone else changed is not overwritten: the restore fails loudly", async () => {
  const { node, live } = queueNode();
  try {
    const page = stubPage({ onCalm: (n) => void (n === 3 && (live.queue = ["d"])) });
    const { env: e } = env(page);
    const why = await rejects(measureNode(e));
    assertEquals(why.startsWith("RESTORE FAILED: Up next changed to neither the cut-off edit's queue nor the one before it"), true);
    assertEquals(why.includes("out/saved-queue-T.json"), true);
    assertEquals(live.queue, ["d"]);
  } finally {
    node.restore();
  }
});

Deno.test("a 409 on the restore is a failed restore", async () => {
  const { node, live } = queueNode();
  try {
    const { env: e } = env(stubPage(), { open: async () => ({ driver: stubPage().driver, close: async () => void (live.refuse = true) }) });
    const why = await rejects(measureNode(e));
    assertEquals(why.startsWith("RESTORE FAILED: the node refused the edit: 409"), true);
  } finally {
    node.restore();
  }
});

Deno.test("when both fail, the measurement's error is said first and the restore's is thrown", async () => {
  const { node, live } = queueNode();
  try {
    const page = stubPage({ drew: () => false });
    const { env: e, log } = env(page, {
      open: async () => ({ driver: page.driver, close: async () => void (live.queue = ["d"]) }),
    });
    const why = await rejects(measureNode(e));
    assertEquals(why.startsWith("RESTORE FAILED"), true);
    assertEquals(log.includes("the measurement failed first: panel no-change warm-up 1 of 1 drew no Up next row"), true);
  } finally {
    node.restore();
  }
});

Deno.test("a sample that drew no Up next row fails the run, and Up next is put back", async () => {
  const { node, live } = queueNode();
  try {
    let draws = 0;
    const page = stubPage({ drew: () => ++draws < 8 }); // the open and the closed panel's three no-change redraws each and the view's first first draw, then its second draws nothing
    const { env: e } = env(page);
    assertEquals(await rejects(measureNode(e)), "view first-draw sample 1 of 2 drew no Up next row");
    assertEquals(live.queue, SAVED);
  } finally {
    node.restore();
  }
});

Deno.test("a sample whose call changes nothing in its target fails the run, naming the target, scenario and sample, and Up next is put back", async () => {
  const { node, live } = queueNode();
  try {
    let views = 0;
    const page = stubPage({ changed: (t, s) => !(t === "view" && s === "one-row" && ++views === 3) });
    const { env: e, files } = env(page);
    assertEquals(await rejects(measureNode(e)), "view one-row sample 2 of 2 changed nothing in the Up next view (with the closed player's panel redrawing beside it): its call gave no DOM mutation there, so the sample holds no draw of it");
    // Never dropped, never taken for a draw: the scenarios that ended are kept, the one that failed is not.
    const partial = JSON.parse(files.get("upnext-dom-T-partial.json")!) as { series: { target: string; scenario: string }[] };
    assertEquals(partial.series.map((s) => s.target + " " + s.scenario), ["panel no-change", "panel one-row", "panel alt-move", "closed-panel no-change", "closed-panel one-row", "view first-draw", "view no-change"]);
    assertEquals(live.queue, SAVED);
  } finally {
    node.restore();
  }
});

Deno.test("the panel's no-change redraw may change nothing; the view's may not", async () => {
  const { node, live } = queueNode();
  try {
    const page = stubPage({ changed: (_, s) => s !== "no-change" });
    const { env: e, files } = env(page);
    assertEquals(await rejects(measureNode(e)), "view no-change warm-up 1 of 1 changed nothing in the Up next view (with the closed player's panel redrawing beside it): its call gave no DOM mutation there, so the sample holds no draw of it");
    const partial = JSON.parse(files.get("upnext-dom-T-partial.json")!) as { series: { target: string; scenario: string }[] };
    assertEquals(partial.series[0].target + " " + partial.series[0].scenario, "panel no-change");
    assertEquals(live.queue, SAVED);
  } finally {
    node.restore();
  }
});

Deno.test("a one-row change edits a row its target draws, read from the page once the fill is back, at every length", async () => {
  const { node } = queueNode();
  try {
    // The view draws a window further down than the panel's, as a scrolled list would.
    const page = stubPage({ drawn: (t, q) => (t === "view" ? q.slice(0, 80) : q.slice(0, 60)).map((hash, at) => ({ at, hash })).slice(t === "view" && q.length > 20 ? 20 : 0) });
    const { env: e } = env(page);
    await measureNode(e);
    // 3 one-row targets at 4 lengths, 3 edits each (a warm-up and 2 samples).
    assertEquals(page.oneRows.length, 36);
    assertEquals(page.oneRows.every((o) => o.changed.length === 1 && o.drawn.includes(o.changed[0])), true);
    // Never a row past the window, which the queue's repeats of the catalogue would have picked (a late row of 10,000).
    assertEquals(Math.max(...page.oneRows.map((o) => o.changed[0])) < 80, true);
    assertEquals(page.oneRows.filter((o) => o.target === "view").every((o) => o.drawn[0] === (o.drawn.length === 4 ? 0 : 20)), true);
  } finally {
    node.restore();
  }
});

Deno.test("a target whose drawn rows cannot take a one-row change ends the run, naming it, and Up next is put back", async () => {
  const { node, live } = queueNode();
  try {
    const page = stubPage({ drawn: (t, q) => q.slice(0, t === "view" ? 1 : 60).map((hash, at) => ({ at, hash })) });
    const { env: e } = env(page);
    assertEquals(await rejects(measureNode(e)), "the Up next view (with the closed player's panel redrawing beside it) draws 1 row: a one-row change needs two");
    assertEquals(live.queue, SAVED);
  } finally {
    node.restore();
  }
});

Deno.test("a target the page cannot show ends the run before its samples, and Up next is put back", async () => {
  const { node, live } = queueNode();
  try {
    const page = stubPage({ cannotShow: (t) => (t === "view" ? "the Up next view did not draw" : undefined) });
    const { env: e, files } = env(page);
    assertEquals(await rejects(measureNode(e)), "the Up next view did not draw");
    const partial = JSON.parse(files.get("upnext-dom-T-partial.json")!) as { series: { target: string }[] };
    assertEquals(partial.series.map((s) => s.target), ["panel", "panel", "panel", "closed-panel", "closed-panel"]);
    assertEquals(live.queue, SAVED);
  } finally {
    node.restore();
  }
});

Deno.test("an Alt-move that changed nothing in the panel fails the run, named", async () => {
  const { node, live } = queueNode();
  try {
    const page = stubPage({ changed: (t, s) => !(t === "panel" && s === "alt-move") });
    const { env: e } = env(page);
    assertEquals(await rejects(measureNode(e)), "panel alt-move warm-up 1 of 1 changed nothing in the full player's Up next panel: its call gave no DOM mutation there, so the sample holds no draw of it");
    assertEquals(live.queue, SAVED);
  } finally {
    node.restore();
  }
});

Deno.test("a no-change redraw of the panel that changed nothing and ran no frame callback is no draw: the run fails, naming it", async () => {
  const { node, live } = queueNode();
  try {
    let samples = 0;
    // The second panel no-change sample: no change, and no frame callback (no sign the redraw ran).
    const page = stubPage({ changed: (_, s) => s !== "no-change", framed: (t, s) => !(t === "panel" && s === "no-change" && ++samples === 2) });
    const { env: e, files } = env(page);
    assertEquals(await rejects(measureNode(e)), "panel no-change sample 1 of 2 changed nothing in the full player's Up next panel and ran no frame callback: nothing shows that its redraw ran, so the sample holds no draw of it");
    assertEquals(files.has("upnext-dom-T-partial.json"), false); // no scenario had ended: nothing kept
    assertEquals(live.queue, SAVED);
  } finally {
    node.restore();
  }
});

Deno.test("what the page did to show a target is said in the log", async () => {
  const { node } = queueNode();
  try {
    const note = "opened the full player with its classes: the node is idle, and openPlayer refuses an idle player";
    const page = stubPage({ showNote: (t) => (t === "panel" ? note : null) });
    const { env: e, log } = env(page);
    await measureNode(e);
    assertEquals(log.filter((l) => l === "  panel: " + note).length, 4); // once per length
  } finally {
    node.restore();
  }
});

Deno.test("a track that starts playing mid-run stops it before the next length, and Up next is put back", async () => {
  const { node, live } = queueNode();
  try {
    const page = stubPage({ onCalm: (n) => void (n === 5 && (live.state = "playing")) });
    const { env: e, log } = env(page);
    const why = await rejects(measureNode(e));
    assertEquals(why, "Up next is restored (3 rows), but the player is playing; it was paused");
    assertEquals(log.includes("the measurement failed first: stopped before 60 rows: a track is playing: pause or stop it first (the node would advance through the measured queue)"), true);
    assertEquals(live.queue, SAVED);
  } finally {
    node.restore();
  }
});

Deno.test("Ctrl-C cuts off a page call that hangs, closes the browser and puts Up next back", async () => {
  const { node, live } = queueNode();
  try {
    const stop = new AbortController();
    const page = stubPage({ hangDraw: (n) => n === 2 && (queueMicrotask(() => stop.abort()), true) });
    const { env: e } = env(page, { signal: stop.signal });
    assertEquals(await rejects(measureNode(e)), "interrupted");
    assertEquals(page.closed, true);
    assertEquals(live.queue, SAVED);
  } finally {
    node.restore();
  }
});

Deno.test("Ctrl-C during an edit that the node took but the page never answered restores from that edit's queue", async () => {
  const { node, live } = queueNode();
  try {
    const stop = new AbortController();
    let pending: Hash[] = [];
    const page = stubPage({
      onEdit: (n, next) => void (n === 3 && (pending = next)),
      hangAfterEdit: (n) => n === 3 && (queueMicrotask(() => stop.abort()), true),
    });
    const { env: e } = env(page, { signal: stop.signal });
    assertEquals(await rejects(measureNode(e)), "interrupted");
    const posts = node.posts().map((p) => p.body as { expect: Hash[]; queue: Hash[] });
    assertEquals(posts[posts.length - 1], { expect: pending, queue: SAVED });
    assertEquals(live.queue, SAVED);
  } finally {
    node.restore();
  }
});

Deno.test("a page call that takes longer than the timeout ends the run, and Up next is put back", async () => {
  const { node, live } = queueNode();
  try {
    const clock = fakeClock();
    const page = stubPage({ hangDraw: (n) => n === 1 && (queueMicrotask(() => clock.fireTimeouts()), true) }, clock);
    const { env: e, log } = env(page, { callTimeoutMs: 20, clock });
    assertEquals(await rejects(measureNode(e)), "a no-change redraw took over 0.02 s"); // the panel's, the first draw of a run
    assertEquals(page.closed, true);
    assertEquals(live.queue, SAVED);
    assertEquals(log[log.length - 1], "Up next restored (3 rows), player paused");
  } finally {
    node.restore();
  }
});

Deno.test("a first fill cut off by Ctrl-C that lands after the restore first looked is still undone", async () => {
  const { node, live } = queueNode();
  try {
    const stop = new AbortController();
    const clock = fakeClock();
    const page = stubPage(
      {
        onEdit: (n) => void (n === 1 && queueMicrotask(() => stop.abort())),
        lateEdit: (n) => (n === 1 ? 20 : undefined), // its expect is the saved queue: the restore's first look sees nothing to do
      },
      clock,
    );
    const { env: e, log } = env(page, { signal: stop.signal, lateEditMs: 300, clock });
    assertEquals(await rejects(measureNode(e)), "interrupted");
    assertEquals(log.includes("the cut-off edit landed"), true);
    const posts = node.posts().map((p) => p.body as { expect: Hash[]; queue: Hash[] });
    assertEquals(posts.length, 2); // the late fill, then the restore from it
    assertEquals(posts[1], { expect: posts[0].queue, queue: SAVED });
    assertEquals(live.queue, SAVED);
  } finally {
    node.restore();
  }
});

Deno.test("a cut-off edit that never lands leaves the saved Up next, called restored after the watch", async () => {
  const { node, live } = queueNode();
  try {
    const stop = new AbortController();
    const page = stubPage({
      onEdit: (n) => void (n === 1 && queueMicrotask(() => stop.abort())),
      lateEdit: (n) => (n === 1 ? Infinity : undefined),
    });
    const { env: e, log } = env(page, { signal: stop.signal });
    assertEquals(await rejects(measureNode(e)), "interrupted");
    assertEquals(node.posts().length, 0);
    assertEquals(live.queue, SAVED);
    assertEquals(log[log.length - 1], "Up next restored (3 rows), player paused");
  } finally {
    node.restore();
  }
});

Deno.test("an Up next that changes to anything else while a cut-off edit is watched fails the restore, naming the saved file", async () => {
  const { node, live } = queueNode();
  try {
    const stop = new AbortController();
    const clock = fakeClock();
    const page = stubPage(
      {
        onEdit: (n) => {
          if (n !== 1) return;
          queueMicrotask(() => stop.abort());
          clock.at(20, () => (live.queue = ["d"])); // someone else's edit
        },
        lateEdit: (n) => (n === 1 ? Infinity : undefined),
      },
      clock,
    );
    const { env: e } = env(page, { signal: stop.signal, lateEditMs: 300, clock });
    const why = await rejects(measureNode(e));
    assertEquals(why.startsWith("RESTORE FAILED: Up next changed to neither the cut-off edit's queue nor the one before it"), true);
    assertEquals(why.includes("out/saved-queue-T.json"), true);
    assertEquals(live.queue, ["d"]);
  } finally {
    node.restore();
  }
});

Deno.test("the node's origin is asked for once, before anything is asked of the node", async () => {
  const { node } = queueNode();
  try {
    const page = stubPage();
    const { env: e, log, connected } = env(page, {}, node.sent);
    await measureNode(e);
    assertEquals(connected.at, { files: 0, logs: 0, requests: 0, pages: 0, pageClosed: false });
    assertEquals(connected.times, 1);
    assertEquals(log[log.length - 1], "Up next restored (3 rows), player paused");
  } finally {
    node.restore();
  }
});

Deno.test("a node whose console does not answer fails the run before anything is saved, asked or opened", async () => {
  const { node, live } = queueNode();
  try {
    const page = stubPage();
    const why = "the console on fake.local does not answer at http://192.0.2.7 (its address from ssh -G)";
    const { env: e, files } = env(page, { connect: () => Promise.reject(new Error(why)) }, node.sent);
    assertEquals(await rejects(measureNode(e)), why);
    assertEquals([files.size, node.sent.length, page.opened], [0, 0, 0]);
    assertEquals(live.queue, SAVED);
  } finally {
    node.restore();
  }
});

/** Requests at an origin, as the fake node sees them: the origin is taken off (the stub page's own posts carry none). Call after queueNode. */
function atOrigin(origin: string) {
  const sent: { url: string; method: string }[] = [];
  const inner = globalThis.fetch;
  globalThis.fetch = ((url: string, init?: RequestInit) => {
    sent.push({ url, method: init?.method ?? "GET" });
    return inner(url.startsWith(origin) ? url.slice(origin.length) : url, init);
  }) as typeof fetch;
  return sent;
}

Deno.test("the node and the browser are spoken to at the connect's origin, not at the node's name", async () => {
  const { node, live } = queueNode();
  const origin = "http://192.0.2.7";
  const sent = atOrigin(origin);
  try {
    const page = stubPage();
    const { env: e } = env(page, { connect: async () => origin });
    await measureNode(e);
    assertEquals(page.origin, origin);
    const run = sent.filter((r) => r.url.includes("/api/player") || r.url.includes("/api/tracks"));
    assertEquals(run.length > 0 && run.every((r) => r.url.startsWith(origin + "/api/")), true);
    // The restore's edit is the run's own, not the page's: it goes to the origin too.
    const posts = sent.filter((r) => r.method === "POST");
    assertEquals(posts[posts.length - 1].url, origin + "/api/queue/edit");
    assertEquals(sent.some((r) => r.url.includes("fake.local")), false);
    assertEquals(live.queue, SAVED);
  } finally {
    node.restore();
  }
});

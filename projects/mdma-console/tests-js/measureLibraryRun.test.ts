/// <reference lib="deno.ns" />
// The library measurement's run (measure/libraryRun.ts) against a fake node and a stubbed page: it
// refuses production before it asks anything, measures every length and scenario, labels the
// made-up lengths, counts the mark facts it writes, and takes every mark it set off again, also
// when the run fails or is cut off mid-mark.
import { assertEquals, fakeNode } from "./fakeNode.ts";
import type { Drawn } from "../measure/gate.ts";
import type { MarkAnswer, Settled, Sort } from "../measure/libraryProbe.ts";
import { type ApiTrack, type Hash, type LibraryResult, syntheticCatalogue } from "../measure/libraryPlan.ts";
import { type LibraryDriver, type LibraryEnv, measureLibrary } from "../measure/libraryRun.ts";

const CATALOGUE: ApiTrack[] = ["a", "b", "c", "d"].map((h, i) => ({ hash: "sha256:" + h, title: "Song " + h, added: "2026-12-0" + (i + 1), marks: h === "b" ? ["liked"] : [] }));

/** A node whose GET /api/tracks holds each track's marks and whose POST /api/marks changes them, as the console's does. */
function marksNode(state = "paused") {
  const marks = new Map(CATALOGUE.map((t) => [t.hash, (t.marks ?? []).slice()]));
  const live = { state, refuse: false };
  const node = fakeNode({});
  const tracks = () => CATALOGUE.map((t) => ({ ...t, marks: marks.get(t.hash)!.slice() }));
  Object.defineProperty(node.answers, "GET /api/player", { get: () => ({ status: 200, body: { state: live.state, now: null, queue: [], preview: null } }) });
  Object.defineProperty(node.answers, "GET /api/tracks", { get: () => ({ status: 200, body: tracks() }) });
  /** A mark call, from the page or from the harness: the hashes whose marks changed. */
  const apply = (action: string, hash: Hash, mark: string): Hash[] => {
    const now = marks.get(hash)!;
    if (action === "mark" && !now.includes(mark)) return (now.push(mark), [hash]);
    if (action === "unmark" && now.includes(mark)) return (marks.set(hash, now.filter((m) => m !== mark)), [hash]);
    return [];
  };
  Object.defineProperty(node.answers, "POST /api/marks", {
    get: () => {
      if (live.refuse) return { status: 502, body: { error: "down" } };
      const body = node.sent[node.sent.length - 1].body as { action: string; hashes: Hash[]; mark: string };
      const changed = apply(body.action, body.hashes[0], body.mark);
      return { status: 200, body: { changed, tracks: tracks().filter((t) => t.hash === body.hashes[0]) } };
    },
  });
  return { node, live, marks, apply, liked: () => [...marks].filter(([, m]) => m.includes("liked")).map(([h]) => h) };
}

type Fake = ReturnType<typeof marksNode>;

type Hooks = {
  /** Whether mark call `n` (from 1) throws before it reaches the node: a page that went away. */
  failMark?: (n: number) => boolean;
  /** Whether mark call `n` reaches the node and is never answered (a cut-off call that landed). */
  lostMark?: (n: number) => boolean;
  /** Whether sort sample `n` fails. */
  failSort?: (n: number) => boolean;
  /** What the page's no-change sample changed and whether a frame callback ran. */
  noChange?: { changed: boolean; framed: boolean };
  scroll?: { changed: boolean; framed: boolean };
  /** What settle `n` (from 1) found, over what a node does today: the heart as the node's marks say, no Facts event, no reload. */
  settled?: (n: number) => Partial<Settled>;
};

/** A page driven as libraryProbe.ts is: it draws the node's catalogue or the made-up one, its marks reach the fake node. */
function stubPage(fake: Fake, hooks: Hooks = {}) {
  let tracks: ApiTrack[] = [];
  const calls: string[] = [];
  let marks = 0;
  let sorts = 0;
  let settles = 0;
  let sort: Sort = { by: "added", dir: "desc" };
  const drawn = (over: Partial<Drawn> = {}): Drawn => ({ ms: 5, drew: true, changed: true, framed: true, ...over });
  const real = () => ((fake.node.answers["GET /api/tracks"] as { body: ApiTrack[] }).body);
  const driver: LibraryDriver = {
    ready: async (n) => (assertEquals(n, real().length), "asset1"),
    async catalogue(rows) {
      calls.push("catalogue " + rows);
      tracks = rows === null ? real() : (syntheticCatalogue(real(), rows) as ApiTrack[]);
      return tracks.length;
    },
    show: async () => void calls.push("show"),
    firstDraw: async () => drawn(),
    noChange: async () => (calls.push("no-change"), drawn(hooks.noChange)),
    async mark(hash, on, timed) {
      const n = ++marks;
      calls.push((on ? "mark " : "unmark ") + hash + (timed ? "" : " untimed"));
      if (hooks.failMark?.(n)) throw new Error("the page went away");
      fake.apply(on ? "mark" : "unmark", hash, "liked");
      if (hooks.lostMark?.(n)) return new Promise<MarkAnswer>(() => {});
      return { ok: true, marks: fake.marks.get(hash)!.slice(), ...(timed ? { ms: 7, changed: true, framed: true } : { ms: null, changed: null, framed: null }) };
    },
    settle: async (hash, on) => ({ painted: fake.marks.get(hash)!.includes("liked") === on, facts: 0, reloaded: false, ...hooks.settled?.(++settles) }),
    sortNow: async () => ({ ...sort }),
    setSort: async (s) => void (calls.push("sort back " + s.by + " " + s.dir), (sort = s)),
    async sort() {
      if (hooks.failSort?.(++sorts)) throw new Error("the sort button is gone");
      sort = { by: "title", dir: sort.by === "title" && sort.dir === "asc" ? "desc" : "asc" };
      return drawn();
    },
    top: async () => void calls.push("top"),
    scroll: async () => (calls.push("scroll"), drawn(hooks.scroll ?? { changed: false, framed: false })),
    end: async () => (calls.push("end"), drawn({ changed: false, framed: false })),
    deep: async (row) => (calls.push("deep " + row), 1020),
    calm: async () => {},
    drawnRows: async () => tracks.slice(0, 3).map((t, at) => ({ at, hash: t.hash })),
  };
  const page = { driver, calls, opened: 0, closed: false, origin: null as string | null };
  return page;
}

function fakeClock() {
  let now = 0;
  return {
    now: () => now,
    sleep: async (ms: number) => void (now += ms),
    timer: (_ms: number, _fn: () => void) => () => {},
    slept: () => now,
  };
}

function env(page: ReturnType<typeof stubPage>, fake: Fake | null, over: Partial<LibraryEnv> = {}) {
  const files = new Map<string, string>();
  const log: string[] = [];
  const connected = { times: 0, requests: -1 };
  const clock = fakeClock();
  const e: LibraryEnv = {
    node: "fake.local",
    address: "192.0.2.7",
    productionNames: ["mdma-johlyroger", "pi"],
    connect: async () => {
      connected.times++;
      connected.requests = fake ? fake.node.sent.length : 0;
      return "";
    },
    label: "dom",
    cpuThrottle: 1,
    runs: 2,
    warmups: 1,
    stamp: "T",
    signal: new AbortController().signal,
    callTimeoutMs: 10_000,
    lateMarkMs: 100,
    clock,
    log: (l) => log.push(l),
    save: async (name, text) => (files.set(name, text), "out/" + name),
    open: async (origin) => {
      page.opened++;
      page.origin = origin;
      return { driver: page.driver, close: async () => void (page.closed = true) };
    },
    ...over,
  };
  return { env: e, files, log, connected, clock };
}

async function rejects(p: Promise<unknown>): Promise<string> {
  try {
    await p;
  } catch (e) {
    return e instanceof Error ? e.message : String(e);
  }
  throw new Error("expected a rejection");
}

Deno.test("production is refused by name before the node is asked anything or a page opened, whatever it answers", async () => {
  const fake = marksNode();
  try {
    for (const over of [{ node: "mdma-johlyroger.local" }, { node: "prod-alias", address: "pi.local" }]) {
      const page = stubPage(fake);
      const { env: e, files, connected } = env(page, fake, over);
      const why = await rejects(measureLibrary(e));
      assertEquals(why.startsWith("not measuring on " + over.node + ": " + over.node + " is production"), true);
      assertEquals([connected.times, fake.node.sent.length, page.opened, files.size], [0, 0, 0, 0]);
    }
  } finally {
    fake.node.restore();
  }
});

Deno.test("a playing node is refused before a page is opened or a mark written", async () => {
  const fake = marksNode("playing");
  try {
    const page = stubPage(fake);
    const { env: e } = env(page, fake);
    assertEquals((await rejects(measureLibrary(e))).includes("a track is playing"), true);
    assertEquals([page.opened, fake.node.posts().length], [0, 0]);
  } finally {
    fake.node.restore();
  }
});

Deno.test("a run measures the node's catalogue, then 1,000 and 10,000 made-up rows, every scenario without the warm-ups, labelled, and says the mark facts it wrote", async () => {
  const fake = marksNode();
  try {
    const page = stubPage(fake);
    const { env: e, files, log } = env(page, fake);
    const result = (await measureLibrary(e))!;
    assertEquals(page.closed, true);
    const scenarios = ["first-draw", "no-change", "one-row", "sort", "scroll", "end"];
    // The deep no-change redraw only where there is a row 1,000 to scroll to.
    assertEquals(
      result.series.map((s) => s.rows + " " + s.catalogue + " " + s.scenario),
      [4, 1000, 10000].flatMap((n) => [...scenarios, ...(n >= 1000 ? ["no-change-deep"] : [])].map((s) => n + " " + (n === 4 ? "real" : "synthetic") + " " + s)),
    );
    // Every scroll and End sample starts right after a fresh top; every deep one is a player event right after scrolling to row 1,000.
    page.calls.forEach((c, i) => {
      if (c === "scroll" || c === "end") assertEquals(page.calls[i - 1], "top");
      if (c.startsWith("deep")) assertEquals([c, page.calls[i + 1]], ["deep 1000", "no-change"]);
    });
    assertEquals(page.calls.filter((c) => c === "scroll" || c === "end").length, 3 * 2 * 3);
    assertEquals(page.calls.filter((c) => c.startsWith("deep")).length, 2 * 3);
    assertEquals(log.filter((l) => l.includes("no-change-deep:")), Array(2).fill("  library no-change-deep: scrolled to row 1000 from the top each sample, the list drawing 1020 rows"));
    for (const s of result.series) assertEquals(s.ms.length, 2);
    // The served catalogue: the node's own, then the made-up lengths; the browser is told, the node never.
    assertEquals(page.calls.filter((c) => c.startsWith("catalogue")), ["catalogue null", "catalogue 1000", "catalogue 10000"]);
    // Each length starts from the top of a freshly mounted list, never where the last one's End left the page.
    for (const n of ["null", "1000", "10000"]) {
      const at = page.calls.indexOf("catalogue " + n);
      assertEquals(page.calls.slice(at, at + 3), ["catalogue " + n, "show", "top"]);
    }
    // One drawn real track, not liked (the second row, a, is first; b is liked): marked, unmarked, marked, and off again untimed.
    assertEquals(page.calls.filter((c) => c.includes("mark")).slice(0, 4), ["mark sha256:c", "unmark sha256:c", "mark sha256:c", "unmark sha256:c untimed"]);
    assertEquals(fake.liked(), ["sha256:b"]);
    // The sort put back for the scenarios after it.
    assertEquals(page.calls.filter((c) => c.startsWith("sort back")), ["sort back added desc", "sort back added desc", "sort back added desc"]);
    const saved = JSON.parse(files.get("library-dom-T.json")!) as LibraryResult;
    assertEquals([saved.realTracks, saved.markFacts, saved.synthetic.startsWith("synthetic: ")], [4, 12, true]);
    assertEquals(log.includes("marks put back (1 track): 12 mark facts written on fake.local"), true);
    assertEquals(log.some((l) => l.includes("up to 12 mark facts on fake.local")), true);
    // What the marks did in the page, said for each length: repainted in place, nothing reloaded.
    assertEquals(log.filter((l) => l.includes("one-row:")), Array(3).fill("  library one-row: 4 marks repainted the heart in place; 0 Facts events reached the page, 0 catalogue reloads followed"));
    assertEquals(fake.node.posts().length, 0);
  } finally {
    fake.node.restore();
  }
});

Deno.test("a run that fails mid one-row takes the mark off from here, after the browser closed, keeps the samples so far, and throws the failure", async () => {
  const fake = marksNode();
  try {
    // The third call (a mark) lands, then the fourth fails before it is sent: the track is left liked.
    const page = stubPage(fake, { failMark: (n) => n === 4 });
    const { env: e, files, log } = env(page, fake, { runs: 4 });
    assertEquals(await rejects(measureLibrary(e)), "the page went away");
    assertEquals(fake.liked(), ["sha256:b"]);
    assertEquals(fake.node.posts().map((p) => p.body), [{ action: "unmark", hashes: ["sha256:c"], mark: "liked" }]);
    assertEquals(page.closed, true);
    const saved = JSON.parse(files.get("library-dom-T-partial.json")!) as LibraryResult;
    assertEquals(saved.series.map((s) => s.scenario), ["first-draw", "no-change"]);
    // 3 page calls landed, and the put-back's unmark.
    assertEquals(saved.markFacts, 4);
    assertEquals(log.includes("marks put back (1 track): 4 mark facts written on fake.local"), true);
  } finally {
    fake.node.restore();
  }
});

Deno.test("a mark cut off after it reached the node is waited for, then taken off", async () => {
  const fake = marksNode();
  try {
    const stop = new AbortController();
    const page = stubPage(fake, { lostMark: (n) => n === 1 && (queueMicrotask(() => stop.abort()), true) });
    const { env: e, log, clock } = env(page, fake, { signal: stop.signal });
    assertEquals(await rejects(measureLibrary(e)), "interrupted");
    assertEquals(fake.liked(), ["sha256:b"]);
    assertEquals(clock.slept(), 100);
    assertEquals(log.some((l) => l.startsWith("a mark call was cut off: waiting 0.1 s")), true);
    // The cut-off mark landed on the node: one fact, and the put-back's unmark another.
    assertEquals(log.includes("the mark the run stopped on landed on fake.local: counted"), true);
    assertEquals(log.includes("marks put back (1 track): 2 mark facts written on fake.local"), true);
  } finally {
    fake.node.restore();
  }
});

Deno.test("a failure after the one-row change writes no unmark: nothing is left marked", async () => {
  const fake = marksNode();
  try {
    const page = stubPage(fake, { failSort: (n) => n === 2 });
    const { env: e, log } = env(page, fake);
    assertEquals(await rejects(measureLibrary(e)), "the sort button is gone");
    assertEquals([fake.liked(), fake.node.posts().length], [["sha256:b"], 0]);
    assertEquals(log.includes("marks put back (1 track): 4 mark facts written on fake.local"), true);
  } finally {
    fake.node.restore();
  }
});

Deno.test("a mark the node will not take off fails loudly, naming the track, after the measurement's own failure is said", async () => {
  const fake = marksNode();
  try {
    const page = stubPage(fake, { failMark: (n) => n === 2 });
    const { env: e, log } = env(page, fake, { open: async () => ({ driver: page.driver, close: async () => void (fake.live.refuse = true) }) });
    const why = await rejects(measureLibrary(e));
    assertEquals(why.startsWith("MARKS NOT PUT BACK: the node refused the unmark: 502"), true);
    assertEquals(why.includes("the run marked sha256:c liked; take it off by hand"), true);
    assertEquals(log.includes("the measurement failed first: the page went away"), true);
  } finally {
    fake.node.restore();
  }
});

Deno.test("a no-change redraw may change nothing if a frame callback ran; scroll and End may draw nothing at all", async () => {
  const fake = marksNode();
  try {
    const { env: e } = env(stubPage(fake, { noChange: { changed: false, framed: true } }), fake);
    assertEquals((await measureLibrary(e))!.series.length, 20); // the deep one too, at 1,000 and 10,000 rows
    const { env: e2 } = env(stubPage(fake, { noChange: { changed: false, framed: false } }), fake);
    assertEquals((await rejects(measureLibrary(e2))).startsWith("library no-change warm-up 1 of 1 changed nothing in the library's Tracks tab and ran no frame callback"), true);
  } finally {
    fake.node.restore();
  }
});

Deno.test("an unmark cut off after it reached the node is counted from the node, and nothing is left to take off", async () => {
  const fake = marksNode();
  try {
    const stop = new AbortController();
    const page = stubPage(fake, { lostMark: (n) => n === 2 && (queueMicrotask(() => stop.abort()), true) });
    const { env: e, log } = env(page, fake, { signal: stop.signal });
    assertEquals(await rejects(measureLibrary(e)), "interrupted");
    assertEquals([fake.liked(), fake.node.posts().length], [["sha256:b"], 0]);
    assertEquals(log.includes("the unmark the run stopped on landed on fake.local: counted"), true);
    assertEquals(log.includes("marks put back (1 track): 2 mark facts written on fake.local"), true);
  } finally {
    fake.node.restore();
  }
});

Deno.test("a mark whose heart the page did not repaint fails the run, naming the sample, and the mark is taken off", async () => {
  const fake = marksNode();
  try {
    const page = stubPage(fake, { settled: (n) => (n === 2 ? { painted: false } : {}) });
    const { env: e } = env(page, fake);
    const why = await rejects(measureLibrary(e));
    assertEquals(why, "library one-row sample 1 of 2 left the heart of sha256:c pressed: the console did not repaint its answer in place");
    assertEquals(fake.liked(), ["sha256:b"]);
  } finally {
    fake.node.restore();
  }
});

Deno.test("a mark followed by a Facts event whose catalogue reload never comes fails the run, naming the sample, and the mark is taken off", async () => {
  const fake = marksNode();
  try {
    const page = stubPage(fake, { settled: (n) => (n === 2 ? { facts: 1 } : {}) });
    const { env: e } = env(page, fake);
    const why = await rejects(measureLibrary(e));
    assertEquals(why.startsWith("library one-row sample 1 of 2 was followed by 1 Facts event(s) but no catalogue reload within 5 s"), true);
    assertEquals(fake.liked(), ["sha256:b"]);
  } finally {
    fake.node.restore();
  }
});

Deno.test("a mark followed by a Facts event and its reload is counted, and the run goes on", async () => {
  const fake = marksNode();
  try {
    const page = stubPage(fake, { settled: (n) => (n === 2 ? { facts: 1, reloaded: true } : {}) });
    const { env: e, log } = env(page, fake);
    assertEquals((await measureLibrary(e)) !== null, true);
    assertEquals(log.filter((l) => l.includes("one-row:"))[0], "  library one-row: 4 marks repainted the heart in place; 1 Facts events reached the page, 1 catalogue reloads followed");
  } finally {
    fake.node.restore();
  }
});

Deno.test("the unmark after an odd count is held to its heart too", async () => {
  const fake = marksNode();
  try {
    const page = stubPage(fake, { settled: (n) => (n === 4 ? { painted: false } : {}) });
    const { env: e } = env(page, fake);
    assertEquals(await rejects(measureLibrary(e)), "the unmark after library one-row left the heart of sha256:c pressed: the console did not repaint its answer in place");
    assertEquals(fake.liked(), ["sha256:b"]);
  } finally {
    fake.node.restore();
  }
});

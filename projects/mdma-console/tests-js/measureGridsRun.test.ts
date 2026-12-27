/// <reference lib="deno.ns" />
// The library grids' run (measure/gridsRun.ts) against a fake node and a stubbed page: it refuses
// production before it asks anything, refuses a playing node, measures every length and scenario
// from a fresh top, changes one card per catalogue event and puts it back, checks that a narrowing
// kept its album, lets only the player event draw nothing, and sends the node nothing but reads.
import { assertEquals, fakeNode } from "./fakeNode.ts";
import type { Drawn } from "../measure/gate.ts";
import { type Card, CHANGED_ARTIST } from "../measure/gridsPlan.ts";
import type { Timed } from "../measure/gridsProbe.ts";
import { type GridsDriver, type GridsEnv, measureGrids } from "../measure/gridsRun.ts";
import { type ApiTrack, syntheticCatalogue } from "../measure/libraryPlan.ts";

const CATALOGUE: ApiTrack[] = ["a", "b", "c", "d"].map((h, i) => ({ hash: "sha256:" + h, title: "Song " + h, album: ["Blue", "Red", "Blue", "Green"][i], added: "2026-12-0" + (i + 1), marks: [] }));

function node(state = "paused") {
  const live = { state };
  const n = fakeNode({ "GET /api/tracks": { status: 200, body: CATALOGUE } });
  Object.defineProperty(n.answers, "GET /api/player", { get: () => ({ status: 200, body: { state: live.state, now: null, queue: [], preview: null } }) });
  return { node: n, live };
}

type Hooks = {
  /** What a sample of `scenario` changed and whether a frame callback ran. */
  drawn?: (scenario: string) => Partial<Drawn>;
  /** The cards a top draws (default: Blue, Green, Red). */
  cards?: Card[];
  /** Whether a catalogue event leaves the card as it was. */
  stale?: boolean;
  /** Whether a narrowing draws no card of its word. */
  lost?: boolean;
};

/** A page driven as gridsProbe.ts is: its grid's cards, Blue's artist changed by a catalogue event, narrowed to a word. */
function stubPage(hooks: Hooks = {}) {
  const calls: string[] = [];
  let changed = false;
  let narrowedTo: string | null = null;
  const all = hooks.cards ?? [{ name: "Blue", meta: "Ann" }, { name: "Green", meta: "Cy" }, { name: "Red", meta: "Bo" }];
  const drawn = (scenario: string): Drawn => ({ ms: 5, drew: true, changed: true, framed: true, ...hooks.drawn?.(scenario) });
  const sample = (scenario: string) => async (): Promise<Drawn> => (calls.push(scenario), drawn(scenario));
  const driver: GridsDriver = {
    ready: async (n) => (assertEquals(n, CATALOGUE.length), "asset1"),
    catalogue: async (rows) => (calls.push("catalogue " + rows), rows === null ? CATALOGUE.length : syntheticCatalogue(CATALOGUE, rows).length),
    show: async () => void calls.push("show"),
    top: async () => void (calls.push("top"), (narrowedTo = null)),
    firstDraw: sample("first-draw"),
    async catalogueEvent(album, on): Promise<Timed> {
      calls.push("catalogue-event " + album + " " + on);
      if (!hooks.stale) changed = on;
      return { ...drawn("catalogue"), ok: true };
    },
    async narrowing(text): Promise<Timed> {
      calls.push("narrowing " + text);
      narrowedTo = text;
      return { ...drawn("narrowing"), ok: true };
    },
    noChange: sample("no-change"),
    calm: async () => {},
    drawnCards: async () =>
      all
        .filter((c) => narrowedTo === null || (!hooks.lost && c.name === narrowedTo))
        .map((c) => (c.name === "Blue" && changed ? { ...c, meta: c.meta + CHANGED_ARTIST } : c)),
  };
  return { driver, calls, opened: 0, closed: false, changed: () => changed };
}

function env(page: ReturnType<typeof stubPage>, over: Partial<GridsEnv> = {}) {
  const files = new Map<string, string>();
  const log: string[] = [];
  const connected = { times: 0 };
  const e: GridsEnv = {
    node: "fake.local",
    address: "192.0.2.7",
    productionNames: ["mdma-johlyroger", "pi"],
    connect: async () => (connected.times++, ""),
    label: "dom",
    cpuThrottle: 1,
    runs: 2,
    warmups: 1,
    stamp: "T",
    signal: new AbortController().signal,
    callTimeoutMs: 10_000,
    clock: { now: () => 0, sleep: async () => {}, timer: () => () => {} },
    log: (l) => log.push(l),
    save: async (name, text) => (files.set(name, text), "out/" + name),
    open: async () => (page.opened++, { driver: page.driver, close: async () => void (page.closed = true) }),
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

Deno.test("production is refused by name or address before the node is asked anything or a page opened", async () => {
  const fake = node();
  try {
    for (const over of [{ node: "mdma-johlyroger.local" }, { node: "prod-alias", address: "pi.local" }]) {
      const page = stubPage();
      const { env: e, files, connected } = env(page, over);
      const why = await rejects(measureGrids(e));
      assertEquals(why.startsWith("not measuring on " + over.node + ": " + over.node + " is production"), true);
      assertEquals([connected.times, fake.node.sent.length, page.opened, files.size], [0, 0, 0, 0]);
    }
  } finally {
    fake.node.restore();
  }
});

Deno.test("a playing node is refused before a page is opened", async () => {
  const fake = node("playing");
  try {
    const page = stubPage();
    assertEquals((await rejects(measureGrids(env(page).env))).includes("a track is playing"), true);
    assertEquals(page.opened, 0);
  } finally {
    fake.node.restore();
  }
});

Deno.test("a run measures each catalogue, every scenario from a fresh top, without the warm-ups, says how often the player event changed the DOM, and only reads the node", async () => {
  const fake = node();
  try {
    const page = stubPage({ drawn: (s) => (s === "no-change" ? { changed: false, framed: false } : {}) });
    const { env: e, files, log } = env(page);
    const result = (await measureGrids(e))!;
    assertEquals(page.closed, true);
    const scenarios = ["first-draw", "catalogue", "narrowing", "no-change"];
    assertEquals(
      result.series.map((s) => [s.target, s.rows, s.catalogue, s.scenario, s.ms.length, s.changed].join(" ")),
      [[4, "real"], [1000, "synthetic"], [10000, "synthetic"]].flatMap(([n, c]) => scenarios.map((s) => ["albums", n, c, s, 2, s === "no-change" ? 0 : 2].join(" "))),
    );
    assertEquals(page.calls.filter((c) => c.startsWith("catalogue ")), ["catalogue null", "catalogue 1000", "catalogue 10000"]);
    // Every sample right after a fresh top.
    page.calls.forEach((c, i) => {
      if (scenarios.includes(c) || c.startsWith("catalogue-event") || c.startsWith("narrowing")) assertEquals(page.calls[i - 1], "top");
    });
    // The first card's album changes, on and off in turn; the narrowing types the next card's name.
    const events = page.calls.filter((c) => c.startsWith("catalogue-event"));
    assertEquals(events.slice(0, 4), ["catalogue-event Blue true", "catalogue-event Blue false", "catalogue-event Blue true", "catalogue-event Blue false"]);
    assertEquals(page.calls.filter((c) => c.startsWith("narrowing")).every((c) => c === "narrowing Green"), true);
    assertEquals(fake.node.sent.every((s) => s.method === "GET" && (s.path === "/api/player" || s.path === "/api/tracks")), true);
    const saved = JSON.parse(files.get("grids-dom-T.json")!);
    assertEquals([saved.realTracks, saved.synthetic.startsWith("synthetic: the catalogues are the library measurement's"), saved.series.length], [4, true, 12]);
    assertEquals(log.some((l) => l.includes("nothing is written on fake.local")), true);
    assertEquals(log.includes("  albums no-change done: the DOM changed in 0 of 2 kept samples"), true);
  } finally {
    fake.node.restore();
  }
});

Deno.test("an odd number of catalogue events leaves the album as served: one more, untimed, puts it back", async () => {
  const fake = node();
  try {
    const page = stubPage();
    const { env: e } = env(page, { warmups: 0, runs: 3 });
    await measureGrids(e);
    const events = page.calls.filter((c) => c.startsWith("catalogue-event"));
    assertEquals(events.slice(0, 4), ["catalogue-event Blue true", "catalogue-event Blue false", "catalogue-event Blue true", "catalogue-event Blue false"]);
    assertEquals(page.changed(), false);
  } finally {
    fake.node.restore();
  }
});

for (const scenario of ["first-draw", "catalogue", "narrowing"]) {
  Deno.test("a " + scenario + " sample that changed nothing fails the run loudly, even with a frame callback, keeping the samples before it", async () => {
    const fake = node();
    try {
      const page = stubPage({ drawn: (s) => (s === scenario ? { changed: false, framed: true } : {}) });
      const { env: e, files } = env(page);
      assertEquals(await rejects(measureGrids(e)), "albums " + scenario + " warm-up 1 of 1 changed nothing in the library's Albums tab: its call gave no DOM mutation there, so the sample holds no draw of it");
      assertEquals(page.closed, true);
      const partial = files.get("grids-dom-T-partial.json");
      assertEquals(partial === undefined ? 0 : JSON.parse(partial).series.length, ["first-draw", "catalogue", "narrowing"].indexOf(scenario));
    } finally {
      fake.node.restore();
    }
  });
}

Deno.test("a catalogue event the grid did not draw fails the run, naming the card", async () => {
  const fake = node();
  try {
    const page = stubPage({ stale: true });
    assertEquals(
      await rejects(measureGrids(env(page).env)),
      "albums catalogue warm-up 1 of 1 left the card of Blue showing \"Ann\": the grid did not draw the catalogue with its artist changed",
    );
  } finally {
    fake.node.restore();
  }
});

Deno.test("a narrowing that does not keep its album's card fails the run", async () => {
  const fake = node();
  try {
    const page = stubPage({ lost: true });
    assertEquals(await rejects(measureGrids(env(page).env)), "albums narrowing warm-up 1 of 1 narrowed to \"Green\" but drew 0 cards and none of Green");
  } finally {
    fake.node.restore();
  }
});

Deno.test("a grid of one album is refused before its samples", async () => {
  const fake = node();
  try {
    const page = stubPage({ cards: [{ name: "Blue", meta: "Ann" }] });
    const { env: e, files } = env(page);
    assertEquals((await rejects(measureGrids(e))).startsWith("the Albums tab draws 1 cards of 1 named album"), true);
    assertEquals([page.calls.includes("first-draw"), files.size], [false, 0]);
  } finally {
    fake.node.restore();
  }
});

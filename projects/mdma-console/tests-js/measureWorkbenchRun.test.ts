/// <reference lib="deno.ns" />
// The workbench measurement's run (measure/workbenchRun.ts) against a fake node and a stubbed page:
// it refuses production before it asks anything, refuses a playing node, measures every step and
// scenario from a fresh top, serves each step's playlist, labels the made-up data, and sends the
// node nothing but reads.
import { assertEquals, fakeNode } from "./fakeNode.ts";
import type { Drawn } from "../measure/gate.ts";
import { type ApiTrack, syntheticCatalogue } from "../measure/libraryPlan.ts";
import type { Pane, Snapshot } from "../measure/workbenchPlan.ts";
import { measureWorkbench, type WorkbenchDriver, type WorkbenchEnv } from "../measure/workbenchRun.ts";

const CATALOGUE: ApiTrack[] = ["a", "b", "c", "d"].map((h, i) => ({ hash: "sha256:" + h, title: "Song " + h, added: "2026-12-0" + (i + 1), marks: [] }));

function node(state = "paused") {
  const live = { state };
  const n = fakeNode({ "GET /api/tracks": { status: 200, body: CATALOGUE } });
  Object.defineProperty(n.answers, "GET /api/player", { get: () => ({ status: 200, body: { state: live.state, now: null, queue: [], preview: null } }) });
  return { node: n, live };
}

type Hooks = {
  /** What a sample of `scenario` changed and whether a frame callback ran. */
  drawn?: (scenario: string) => Partial<Drawn>;
  /** The playlist rows the page draws, from the one it shows (default: its first 3 lines at their places). */
  plRows?: (shown: Snapshot) => { at: number; hash: string }[];
  /** Whether playlist `n` served (from 1) never reaches the pane, which goes on showing the one before. */
  stale?: (n: number) => boolean;
};

/** A page driven as workbenchProbe.ts is: it draws the node's catalogue or the made-up one, and the playlist served to it. */
function stubPage(hooks: Hooks = {}) {
  let shown: Snapshot | null = null;
  let playlists = 0;
  let focus: Pane | null = null;
  const calls: string[] = [];
  const sample = (scenario: string) => async (): Promise<Drawn> => (calls.push(scenario), { ms: 5, drew: true, changed: true, framed: true, ...hooks.drawn?.(scenario) });
  const driver: WorkbenchDriver = {
    ready: async (n) => (assertEquals(n, CATALOGUE.length), "asset1"),
    catalogue: async (rows) => (calls.push("catalogue " + rows), rows === null ? CATALOGUE.length : syntheticCatalogue(CATALOGUE, rows).length),
    async playlist(s) {
      calls.push("playlist " + s.entries.length);
      if (!hooks.stale?.(++playlists)) shown = s;
    },
    show: async () => void calls.push("show"),
    firstDraw: sample("first-draw"),
    noChange: sample("no-change"),
    top: async (pane) => void (calls.push("top " + pane), (focus = pane)),
    scroll: sample("scroll"),
    end: async () => (assertEquals(focus, "lib"), sample("end")()),
    step: async () => (assertEquals(focus, "pl"), sample("cursor-step")()),
    calm: async () => {},
    drawnRows: async (pane) => (pane === "pl" && shown ? (hooks.plRows ?? ((s) => s.entries.slice(0, 3).map((e, at) => ({ at, hash: e.hash }))))(shown) : []),
    lines: async () => shown?.entries.length ?? 0,
  };
  return { driver, calls, opened: 0, closed: false };
}

function env(page: ReturnType<typeof stubPage>, over: Partial<WorkbenchEnv> = {}) {
  const files = new Map<string, string>();
  const log: string[] = [];
  const connected = { times: 0 };
  const e: WorkbenchEnv = {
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
    for (const over of [{ node: "mdma-johlyroger.local" }, { node: "MDMA-JOHLYROGER.local." }, { node: "prod-alias", address: "pi.local" }]) {
      const page = stubPage();
      const { env: e, files, connected } = env(page, over);
      const why = await rejects(measureWorkbench(e));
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
    const { env: e } = env(page);
    assertEquals((await rejects(measureWorkbench(e))).includes("a track is playing"), true);
    assertEquals(page.opened, 0);
  } finally {
    fake.node.restore();
  }
});

Deno.test("a run measures each catalogue with a playlist of 60 and of 1,000 lines, every scenario from a fresh top, without the warm-ups, and only reads the node", async () => {
  const fake = node();
  try {
    const page = stubPage();
    const { env: e, files, log } = env(page);
    const result = (await measureWorkbench(e))!;
    assertEquals(page.closed, true);
    const scenarios = ["first-draw", "no-change", "scroll", "end", "cursor-step"];
    assertEquals(
      result.series.map((s) => [s.rows, s.catalogue, s.lines, s.scenario, s.ms.length].join(" ")),
      [[4, "real"], [1000, "synthetic"], [10000, "synthetic"]].flatMap(([n, c]) => [60, 1000].flatMap((lines) => scenarios.map((s) => [n, c, lines, s, 2].join(" ")))),
    );
    // Each catalogue loaded once, each step's playlist served before its samples.
    assertEquals(page.calls.filter((c) => c.startsWith("catalogue") || c.startsWith("playlist")), [
      "catalogue null", "playlist 60", "playlist 1000", "catalogue 1000", "playlist 60", "playlist 1000", "catalogue 10000", "playlist 60", "playlist 1000",
    ]);
    // Every sample right after a fresh top, of the pane it acts in: the cursor step the playlist's, the others the library's.
    page.calls.forEach((c, i) => {
      if (scenarios.includes(c)) assertEquals(page.calls[i - 1], c === "cursor-step" ? "top pl" : "top lib");
    });
    assertEquals(fake.node.sent.every((s) => s.method === "GET") && fake.node.sent.every((s) => s.path === "/api/player" || s.path === "/api/tracks"), true);
    const saved = JSON.parse(files.get("workbench-dom-T.json")!);
    assertEquals([saved.realTracks, saved.synthetic.startsWith("synthetic: every playlist is made up"), saved.series.length], [4, true, 30]);
    assertEquals(log.some((l) => l.includes("nothing is written on fake.local")), true);
  } finally {
    fake.node.restore();
  }
});

Deno.test("a cursor step that changed nothing fails the run loudly, keeping the samples before it in a partial file", async () => {
  const fake = node();
  try {
    const page = stubPage({ drawn: (s) => (s === "cursor-step" ? { changed: false, framed: false } : {}) });
    const { env: e, files } = env(page);
    assertEquals(await rejects(measureWorkbench(e)), "workbench cursor-step warm-up 1 of 1 changed nothing in the playlist workbench: its call gave no DOM mutation there, so the sample holds no draw of it");
    assertEquals([page.closed, JSON.parse(files.get("workbench-dom-T-partial.json")!).series.length], [true, 4]);
  } finally {
    fake.node.restore();
  }
});

Deno.test("a playlist pane that draws other lines than the served ones fails before any sample", async () => {
  const fake = node();
  try {
    const page = stubPage({ plRows: (s) => s.entries.slice(0, 3).map((e, at) => ({ at: at + 1, hash: e.hash })) });
    const { env: e, files } = env(page);
    assertEquals(await rejects(measureWorkbench(e)), "the playlist pane does not draw the served playlist of 60 lines (it says 60 lines, 3 rows drawn)");
    assertEquals([page.calls.includes("first-draw"), files.size], [false, 0]);
  } finally {
    fake.node.restore();
  }
});

Deno.test("a playlist pane still drawing the 60-line playlist at the 1,000-line step fails there, by its line count, keeping the 60-line samples", async () => {
  const fake = node();
  try {
    // Over 4 tracks both playlists start at the same track (60 and 1,000 are 0 mod 4): the rows drawn
    // agree, and only the length the pane says tells them apart.
    const page = stubPage({ stale: (n) => n === 2 });
    const { env: e, files } = env(page);
    assertEquals(await rejects(measureWorkbench(e)), "the playlist pane does not draw the served playlist of 1000 lines (it says 60 lines, 3 rows drawn)");
    const saved = JSON.parse(files.get("workbench-dom-T-partial.json")!);
    assertEquals(saved.series.map((s: { lines: number }) => s.lines), [60, 60, 60, 60, 60]);
  } finally {
    fake.node.restore();
  }
});

/// <reference lib="deno.ns" />
// The library measurement's plan (measure/libraryPlan.ts): where and at which lengths it measures,
// the made-up catalogue it serves the browser, the track the one-row change marks, how its results
// compare; and the refusals every harness shares (measure/refusals.ts), production among them.
import { assertEquals } from "./fakeNode.ts";
import {
  type ApiTrack,
  compare,
  lengths,
  type LibraryResult,
  type LibrarySeries,
  markFactsAtMost,
  oneRowTrack,
  PLACE,
  PLAN,
  ROWS,
  SCENARIOS,
  DEEP_ROW,
  hasDepth,
  syntheticCatalogue,
  table,
} from "../measure/libraryPlan.ts";
import { productionNames, productionRefusal } from "../measure/refusals.ts";
import { installGate } from "../measure/gate.ts";

const throws = (fn: () => unknown, part: string) => {
  try {
    fn();
  } catch (e) {
    assertEquals(String(e).includes(part), true);
    return;
  }
  throw new Error("expected a throw: " + part);
};

Deno.test("the library is its Tracks tab: the route, the whole view watched, and rows read the same in today's DOM build and the utsikt one", () => {
  assertEquals([PLACE.route, PLACE.region], ["#/library/tracks", "#view"]);
  assertEquals(PLACE.rows + " " + PLACE.row, ROWS.utsikt);
  assertEquals(ROWS.dom, ROWS.utsikt);
  assertEquals(ROWS.utsikt, "#view ul.trows li[data-at] .trow[data-mid]");
  assertEquals(PLACE.sort, '#view [data-col="title"] button[data-sort]');
});

Deno.test("seven scenarios, in order; only the no-change redraws may leave the DOM as it was, scroll and End are held to the frame budget alone, and the deep one needs row 1,000", () => {
  assertEquals(SCENARIOS, ["first-draw", "no-change", "one-row", "sort", "scroll", "end", "no-change-deep"]);
  assertEquals(PLAN.scenarios, SCENARIOS);
  assertEquals(PLAN.mayStayUnchanged, ["no-change", "no-change-deep"]);
  assertEquals([DEEP_ROW, hasDepth(967), hasDepth(1000), hasDepth(10000)], [1000, false, true, true]);
  assertEquals(PLAN.budgetOnly, ["scroll", "end"]);
});

Deno.test("the lengths are the node's catalogue, then 1,000 and 10,000 made-up rows, shortest first; a made-up length the node's equals is the node's", () => {
  assertEquals(lengths(975), [{ rows: 975, catalogue: "real" }, { rows: 1000, catalogue: "synthetic" }, { rows: 10000, catalogue: "synthetic" }]);
  assertEquals(lengths(1000), [{ rows: 1000, catalogue: "real" }, { rows: 10000, catalogue: "synthetic" }]);
  assertEquals(lengths(1500).map((l) => l.rows), [1000, 1500, 10000]);
});

const REAL: ApiTrack[] = [
  { hash: "sha256:aa", title: "One", artist: "A", added: "2026-12-01T00:00:00+00:00", marks: [], cover_url: "/c/aa" },
  { hash: "sha256:bb", title: "Two", artist: "B", added: "2026-12-02T00:00:00+00:00", marks: ["liked"], cover_url: "/c/bb" },
  { hash: "sha256:cc", title: null, artist: "C", added: null, marks: [] },
];

Deno.test("the made-up catalogue is the node's tracks, then copies of them in turn with made-up hashes, marked titles, and added before any real track", () => {
  const made = syntheticCatalogue(REAL, 8) as ApiTrack[];
  assertEquals(made.length, 8);
  assertEquals(made.slice(0, 3), REAL);
  assertEquals(made[3], { ...REAL[0], hash: "sha256:5e" + "3".padStart(62, "0"), title: "One · synthetic 3", added: "1970-01-01T00:00:00+00:00" });
  // Every other field is the copied track's (its row costs what a real one does), its marks too.
  assertEquals([made[4].artist, made[4].cover_url, made[4].marks], ["B", "/c/bb", ["liked"]]);
  assertEquals(made[5].title, "Untitled · synthetic 5");
  assertEquals(new Set(made.map((t) => t.hash)).size, 8);
  // Fewer than the node has: its first ones, nothing made up.
  assertEquals(syntheticCatalogue(REAL, 2), REAL.slice(0, 2));
});

Deno.test("the made-up catalogue reaches 10,000 rows with no hash twice, and refuses an empty catalogue or a made-up hash that is a real one", () => {
  const made = syntheticCatalogue(REAL, 10000) as ApiTrack[];
  assertEquals([made.length, new Set(made.map((t) => t.hash)).size], [10000, 10000]);
  throws(() => syntheticCatalogue([], 10), "empty");
  throws(() => syntheticCatalogue([...REAL, { hash: "sha256:5e" + "4".padStart(62, "0") }], 6), "a made-up hash is a real track's");
});

Deno.test("the made-up catalogue is sent to the page as source text: it uses nothing from its module", () => {
  const sent = new Function("return (" + String(syntheticCatalogue) + ")")() as typeof syntheticCatalogue;
  assertEquals(sent(REAL, 5), syntheticCatalogue(REAL, 5));
});

Deno.test("the gate answers the browser's GET /api/tracks with the made-up catalogue while one is served, from the node's answer, and nothing else", async () => {
  // deno-lint-ignore no-explicit-any
  const g = globalThis as any;
  const kept = { fetch: g.fetch, raf: g.requestAnimationFrame, caf: g.cancelAnimationFrame };
  const asked: string[] = [];
  g.requestAnimationFrame = () => 0;
  g.cancelAnimationFrame = () => {};
  g.fetch = (url: string, init?: RequestInit) => {
    asked.push((init?.method ?? "GET") + " " + url);
    return Promise.resolve(new Response(JSON.stringify(url.startsWith("/api/tracks?") || url === "/api/tracks" ? REAL : { other: true })));
  };
  try {
    installGate();
    g.__gate.serveTracks((real: unknown[]) => syntheticCatalogue(real, 5));
    assertEquals(((await (await fetch("/api/tracks")).json()) as unknown[]).length, 5);
    assertEquals((await (await fetch("/api/tracks/match?q=x")).json()) as unknown, { other: true });
    assertEquals((await (await fetch("/api/player")).json()) as unknown, { other: true });
    g.__gate.serveTracks(null);
    assertEquals(((await (await fetch("/api/tracks")).json()) as unknown[]).length, 3);
    // Every request still went to the node: the made-up rows are made from its answer.
    assertEquals(asked, ["GET /api/tracks", "GET /api/tracks/match?q=x", "GET /api/player", "GET /api/tracks"]);
  } finally {
    Object.assign(g, { fetch: kept.fetch, requestAnimationFrame: kept.raf, cancelAnimationFrame: kept.caf });
    delete g.__gate;
  }
});

Deno.test("the one-row change marks a drawn track of the node's from the second row on, never a made-up one nor one already liked", () => {
  const made = syntheticCatalogue(REAL, 6) as ApiTrack[];
  const drawn = (hashes: string[]) => hashes.map((hash, at) => ({ at, hash }));
  assertEquals(oneRowTrack(drawn(["sha256:aa", "sha256:cc"]), REAL), "sha256:cc");
  // The second row is liked, the third made up: the fourth.
  assertEquals(oneRowTrack(drawn(["sha256:cc", "sha256:bb", made[3].hash, "sha256:aa"]), REAL), "sha256:aa");
  throws(() => oneRowTrack(drawn(["sha256:aa", "sha256:bb", made[4].hash]), REAL), "no row the library draws");
  throws(() => oneRowTrack(drawn(["sha256:aa"]), REAL), "no row the library draws (1, from the second)");
});

Deno.test("a run writes at most each length's samples and warm-ups in mark facts, and one more to unmark after an odd count", () => {
  assertEquals(markFactsAtMost(3, 3, 20), 72);
  assertEquals(markFactsAtMost(2, 2, 2), 8);
});

const series = (rows: number, scenario: LibrarySeries["scenario"], ms: number[], catalogue: LibrarySeries["catalogue"] = "real"): LibrarySeries => ({ target: "library", rows, catalogue, scenario, ms });
const result = (label: string, s: LibrarySeries[]): LibraryResult => ({ label, node: "n", asset: "t", cpuThrottle: 1, at: "now", realTracks: 975, synthetic: "made up", markFacts: 72, series: s });

Deno.test("the table marks the made-up lengths and a redraw over 16 ms, never a first draw, and says how many mark facts the run wrote", () => {
  const out = table(result("dom", [series(975, "first-draw", [90]), series(975, "no-change", [103]), series(10000, "scroll", [3], "synthetic")])).split("\n");
  assertEquals([out[2].includes("first-draw"), out[2].includes("over")], [true, false]);
  assertEquals([out[3].includes("over 16 ms"), out[3].includes("synthetic")], [true, false]);
  assertEquals([out[4].includes("10000"), out[4].endsWith("synthetic")], [true, true]);
  assertEquals(out[5], "72 mark facts written on n (liked, on and off again)");
  assertEquals(out[6], "rows marked synthetic: made up");
});

Deno.test("a comparison pairs series by target, length and scenario, and holds scroll and End to the budget alone", () => {
  const a = result("dom", [series(975, "no-change", [100]), series(1000, "sort", [100], "synthetic"), series(10000, "scroll", [2], "synthetic")]);
  const b = result("utsikt", [series(1000, "sort", [40], "synthetic"), series(975, "no-change", [8]), series(10000, "scroll", [20], "synthetic"), series(10000, "end", [25], "synthetic")]);
  const out = compare(a, b).split("\n");
  assertEquals(out.length, 7);
  assertEquals(out[3].includes("975") && out[3].includes("no-change") && out[3].includes("0.08x"), true);
  assertEquals(out[4].includes("1000") && out[4].includes("sort") && out[4].includes("0.40x") && out[4].includes("synthetic"), true);
  // Scroll: no ratio against a build that draws nothing on it, only the budget.
  assertEquals(out[5].includes("scroll") && out[5].includes("budget") && !out[5].includes("10.00x") && out[5].includes("over 16 ms"), true);
  assertEquals(out[6].includes("end") && out[6].includes("missing") && out[6].includes("budget"), true);
});

Deno.test("a comparison never pairs a real series with a made-up one of the same length and scenario", () => {
  const a = result("dom", [series(1000, "sort", [100], "real")]);
  const b = result("utsikt", [series(1000, "sort", [40], "synthetic")]);
  const out = compare(a, b).split("\n");
  assertEquals(out.length, 5);
  assertEquals([out[3].includes("missing"), out[3].includes("0.40x"), out[4].includes("missing"), out[4].endsWith("synthetic")], [true, false, true, true]);
});

Deno.test("a comparison refuses an Up next file", () => {
  const upnext = { ...result("upnext", []), series: [{ target: "view", rows: 60, scenario: "no-change", ms: [2] }] } as unknown as LibraryResult;
  throws(() => compare(upnext, result("utsikt", [])), "upnext: its series name a target other than the library");
});

Deno.test("production's names are check-host.sh's, its one list; a text without the list is refused, never read as no production", () => {
  assertEquals(productionNames('#!/usr/bin/env bash\nset -f\nPRODUCTION_NAMES=(mdma-johlyroger pi)\nSTAGE_HOST="x"\n'), ["mdma-johlyroger", "pi"]);
  throws(() => productionNames("#!/usr/bin/env bash\n"), "no PRODUCTION_NAMES");
  throws(() => productionNames("PRODUCTION_NAMES=()\n"), "no PRODUCTION_NAMES");
  // A quoted or uppercase entry would never match a normalised name: refused, never failing open.
  throws(() => productionNames('PRODUCTION_NAMES=("mdma-johlyroger" pi)\n'), 'holds "mdma-johlyroger", not a plain name');
  throws(() => productionNames("PRODUCTION_NAMES=(Pi)\n"), "holds Pi");
});

Deno.test("the real check-host.sh names mdma-johlyroger as production", async () => {
  const text = await Deno.readTextFile(new URL("../../../scripts/deploy/check-host.sh", import.meta.url));
  assertEquals(productionNames(text).includes("mdma-johlyroger"), true);
});

Deno.test("production is refused by its name or by its address, as check-host.sh compares them, and stage2 is not", () => {
  const names = ["mdma-johlyroger", "pi"];
  for (const [node, address] of [["mdma-johlyroger.local", "192.0.2.9"], ["MDMA-JOHLYROGER.local.", "192.0.2.9"], ["alias", "pi.local"], ["pi", "pi"]]) {
    assertEquals(productionRefusal(node, address, names, "why")?.startsWith(node + " is production"), true);
  }
  assertEquals(productionRefusal("mdma-stage2.local", "192.0.2.7", names, "why"), null);
});

/// <reference lib="deno.ns" />
// The library grids' measurement plan (measure/gridsPlan.ts, #262 S5.2's baseline): where the Albums
// tab is measured, the one selector for today's DOM cards and the coming utsikt ones, its scenarios
// and the one that may draw nothing, the catalogue change it serves, and how its results compare.
import { assertEquals } from "./fakeNode.ts";
import {
  CARDS,
  CHANGED_ARTIST,
  changedCatalogue,
  compare,
  gridChoices,
  type GridsResult,
  type GridsSeries,
  PLACE,
  PLAN,
  rule,
  SCENARIOS,
  steps,
  table,
} from "../measure/gridsPlan.ts";
import { PLAN as LIBRARY_PLAN } from "../measure/libraryPlan.ts";
import { PLAN as WORKBENCH_PLAN } from "../measure/workbenchPlan.ts";
import { judged } from "../measure/runKit.ts";

const throws = (fn: () => unknown, part: string) => {
  try {
    fn();
  } catch (e) {
    assertEquals(String(e).includes(part), true);
    return;
  }
  throw new Error("expected a throw: " + part);
};

Deno.test("the Albums tab is measured on its route, switched to from Tracks, the whole view watched, its cards read with one selector for today's DOM and the utsikt cards", () => {
  assertEquals([PLACE.route, PLACE.from, PLACE.region], ["#/library/albums", "#/library/tracks", "#view"]);
  assertEquals(CARDS, { dom: "#view .grid a.card", utsikt: "#view .grid a.card" });
  assertEquals([PLACE.card, PLACE.name, PLACE.meta], [CARDS.dom, ".t", ".m"]);
  assertEquals(PLACE.input, '#view input[type="search"]');
  assertEquals([PLACE.tracks, PLACE.match], ["/api/tracks", "/api/library/match"]);
});

Deno.test("four scenarios, in the design's order; only the player event may draw nothing, and no scenario is held to the budget alone", () => {
  assertEquals(SCENARIOS, ["first-draw", "catalogue", "narrowing", "no-change"]);
  assertEquals(PLAN.scenarios, SCENARIOS);
  assertEquals(PLAN.mayDrawNothing, ["no-change"]);
  assertEquals(SCENARIOS.map((s) => [rule(s).mayStayUnchanged, rule(s).mayDrawNothing]), [[false, false], [false, false], [false, false], [false, true]]);
});

/** A sample that changed nothing and ran no frame callback: what a utsikt grid that does not hear the player gives. */
const NOTHING = { ms: 3, changed: false, framed: false, drew: true };

Deno.test("a player event that draws nothing is kept for the albums grid; any other of its scenarios that changes nothing fails loudly", () => {
  assertEquals(judged(NOTHING, rule("no-change"), "albums no-change sample 1 of 2"), 3);
  for (const s of SCENARIOS.filter((s) => s !== "no-change")) {
    throws(() => judged(NOTHING, rule(s), "albums " + s + " sample 1 of 2"), "albums " + s + " sample 1 of 2 changed nothing in the library's Albums tab");
    // Not even a frame callback lets it through: those scenarios must draw.
    throws(() => judged({ ...NOTHING, framed: true }, rule(s), "x"), "changed nothing");
  }
  // The player event must still find the grid drawn.
  throws(() => judged({ ...NOTHING, drew: false }, rule("no-change"), "albums no-change sample 1 of 2"), "drew no album card row");
});

Deno.test("the exception is the albums grid's alone: the library's and the workbench's no-change still need a frame callback when nothing changed", () => {
  for (const plan of [LIBRARY_PLAN, WORKBENCH_PLAN]) {
    const r = { name: plan.name, rows: "x", mayStayUnchanged: plan.mayStayUnchanged.includes("no-change"), mayDrawNothing: plan.budgetOnly.includes("no-change" as never) };
    throws(() => judged(NOTHING, r, "s"), "ran no frame callback");
  }
});

Deno.test("the steps are the library measurement's catalogues: the node's own, then 1,000 and 10,000 made-up tracks", () => {
  assertEquals(steps(967), [{ rows: 967, catalogue: "real" }, { rows: 1000, catalogue: "synthetic" }, { rows: 10000, catalogue: "synthetic" }]);
});

const TRACKS = [
  { hash: "a", album: "Blue", artist: "Ann" },
  { hash: "b", album: "Red", artist: "Bo" },
  { hash: "c", album: "Blue", artist: null },
];

Deno.test("the catalogue change marks the artist of every track of one album, and only those; off, the catalogue is as served", () => {
  assertEquals(changedCatalogue(TRACKS, "Blue", true), [
    { hash: "a", album: "Blue", artist: "Ann" + CHANGED_ARTIST },
    { hash: "b", album: "Red", artist: "Bo" },
    { hash: "c", album: "Blue", artist: CHANGED_ARTIST },
  ]);
  assertEquals(CHANGED_ARTIST, " · measured");
  assertEquals(changedCatalogue(TRACKS, "Blue", false), TRACKS);
  throws(() => changedCatalogue(TRACKS, "Green", true), "no track of the album Green");
});

Deno.test("the catalogue change uses nothing from its file's scope: it is sent to the page as source text", () => {
  const sent = new Function("return " + String(changedCatalogue))() as typeof changedCatalogue;
  assertEquals(sent(TRACKS, "Red", true)[1], { hash: "b", album: "Red", artist: "Bo" + CHANGED_ARTIST });
});

Deno.test("the album changed is the first card drawn and the narrowing word the next card's name; a grid of fewer than two named albums is refused", () => {
  const card = (name: string) => ({ name, meta: "" });
  assertEquals(gridChoices([card("Blue"), card("Blue"), card("Red")]), { album: "Blue", word: "Red" });
  throws(() => gridChoices([card("Blue"), card("Blue")]), "the Albums tab draws 2 cards of 1 named album");
  throws(() => gridChoices([card(""), card("Red")]), "1 named album");
});

const series = (rows: number, scenario: GridsSeries["scenario"], ms: number[], changed = ms.length, catalogue: GridsSeries["catalogue"] = "real"): GridsSeries => ({
  target: "albums",
  rows,
  catalogue,
  scenario,
  ms,
  changed,
});
const result = (label: string, s: GridsSeries[]): GridsResult => ({ label, node: "n", asset: "t", cpuThrottle: 1, at: "now", realTracks: 967, synthetic: "made up", series: s });

Deno.test("the table says how often the player event changed the DOM, names a made-up catalogue, marks a redraw over 16 ms but never a first draw, and says nothing was written", () => {
  const out = table(result("dom", [series(967, "first-draw", [150]), series(967, "no-change", [40, 50], 2), series(10000, "no-change", [3, 4], 0, "synthetic")])).split("\n");
  assertEquals([out[2].includes("first-draw"), out[2].includes("over")], [true, false]);
  assertEquals([out[3].includes("over 16 ms"), out[3].endsWith("DOM changed in 2 of 2")], [true, true]);
  assertEquals([out[4].includes("over"), out[4].endsWith("synthetic, DOM changed in 0 of 2")], [false, true]);
  assertEquals(out.slice(5), ["nothing written on n", "made up"]);
});

Deno.test("a comparison pairs series by length, scenario and catalogue kind, and gives the player event a ratio", () => {
  const a = result("dom", [series(967, "no-change", [100]), series(1000, "catalogue", [80], 1, "synthetic")]);
  const b = result("utsikt", [series(967, "no-change", [5], 0), series(1000, "catalogue", [40], 1, "real")]);
  const out = compare(a, b).split("\n");
  assertEquals(out.length, 6);
  assertEquals([out[3].includes("no-change"), out[3].includes("0.05x")], [true, true]);
  assertEquals(out.slice(4).map((l) => l.includes("missing")), [true, true]);
});

Deno.test("a comparison refuses a library or workbench file", () => {
  const other = { ...result("library", []), series: [{ target: "library", rows: 967, catalogue: "real", scenario: "end", ms: [2] }] } as unknown as GridsResult;
  throws(() => compare(other, result("utsikt", [])), "library: its series name a target other than the albums grid");
});

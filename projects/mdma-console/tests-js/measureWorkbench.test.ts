/// <reference lib="deno.ns" />
// The workbench measurement's plan (measure/workbenchPlan.ts): where it measures, the made-up
// playlists it serves the browser over the library measurement's catalogues, its scenarios, and how
// its results compare; and the gate's served answer (measure/gate.ts serveGet), which never reaches the node.
import { assertEquals } from "./fakeNode.ts";
import {
  compare,
  OPEN_ROUTE,
  PLACE,
  PLAN,
  PLAYLIST_LINES,
  PLAYLIST_NAME,
  SCENARIOS,
  servedPlaylist,
  steps,
  table,
  type WorkbenchResult,
  type WorkbenchSeries,
} from "../measure/workbenchPlan.ts";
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

Deno.test("the workbench is its edit route for the made-up playlist, the whole view watched, and each pane's rows read the same in today's DOM build and the utsikt one", () => {
  assertEquals([PLACE.route, PLACE.playlist, PLACE.region], ["#/playlist/" + PLAYLIST_NAME + "/edit", "/api/playlists/" + PLAYLIST_NAME, "#view"]);
  // One selector a pane, for today's DOM panes and the utsikt ones alike.
  assertEquals([PLACE.rows.lib + " " + PLACE.row, PLACE.rows.pl + " " + PLACE.row], [
    '#view [data-pane="lib"] ul.trows li[data-at] .trow[data-mid]',
    '#view [data-pane="pl"] ul.trows li[data-at] .trow[data-mid]',
  ]);
  assertEquals(PLACE.count, '#view [data-pane="pl"] h2 .kicker');
  // The page opens elsewhere: the playlist is served before the workbench first asks for it.
  assertEquals(OPEN_ROUTE === PLACE.route, false);
});

Deno.test("five scenarios, in order, none of them an edit or a mark; only the no-change redraw may leave the DOM as it was, scroll and End are held to the frame budget alone", () => {
  assertEquals(SCENARIOS, ["first-draw", "no-change", "scroll", "end", "cursor-step"]);
  assertEquals(PLAN.scenarios, SCENARIOS);
  assertEquals(PLAN.mayStayUnchanged, ["no-change"]);
  assertEquals(PLAN.budgetOnly, ["scroll", "end"]);
});

Deno.test("the steps are the library measurement's catalogues, shortest first, each with a playlist of 60 and of 1,000 lines", () => {
  assertEquals(PLAYLIST_LINES, [60, 1000]);
  assertEquals(steps(967), [
    { rows: 967, catalogue: "real", lines: 60 },
    { rows: 967, catalogue: "real", lines: 1000 },
    { rows: 1000, catalogue: "synthetic", lines: 60 },
    { rows: 1000, catalogue: "synthetic", lines: 1000 },
    { rows: 10000, catalogue: "synthetic", lines: 60 },
    { rows: 10000, catalogue: "synthetic", lines: 1000 },
  ]);
  assertEquals(steps(1000).map((s) => s.rows + " " + s.catalogue), ["1000 real", "1000 real", "10000 synthetic", "10000 synthetic"]);
});

Deno.test("the served playlist names the node's tracks in turn from the one at its length, round again when it has fewer, and refuses an empty catalogue", () => {
  const real = ["sha256:aa", "sha256:bb", "sha256:cc"];
  const s = servedPlaylist(real, 7);
  // 7 lines start at track 7 mod 3 = 1.
  assertEquals(s.entries.map((e) => e.hash), ["sha256:bb", "sha256:cc", "sha256:aa", "sha256:bb", "sha256:cc", "sha256:aa", "sha256:bb"]);
  assertEquals([s.entries.every((e) => e.status === "Track"), s.version], [true, "measure-7"]);
  assertEquals(servedPlaylist(real, 2).entries.map((e) => e.hash), ["sha256:cc", "sha256:aa"]);
  assertEquals(servedPlaylist(real, 1000).entries.length, 1000);
  throws(() => servedPlaylist([], 60), "empty");
});

Deno.test("over a catalogue like stage2's, the 60-line and the 1,000-line playlists differ from their first line on", () => {
  const real = Array.from({ length: 967 }, (_, i) => "sha256:" + i);
  const [short, long] = PLAYLIST_LINES.map((n) => servedPlaylist(real, n).entries.map((e) => e.hash));
  assertEquals([short[0], long[0]], ["sha256:60", "sha256:33"]);
  assertEquals(short.every((h, i) => h !== long[i]), true);
});

Deno.test("the gate answers a served GET itself, never asking the node, held or not; other requests and other methods still reach the node", async () => {
  // deno-lint-ignore no-explicit-any
  const g = globalThis as any;
  const kept = { fetch: g.fetch, raf: g.requestAnimationFrame, caf: g.cancelAnimationFrame };
  const asked: string[] = [];
  g.requestAnimationFrame = () => 0;
  g.cancelAnimationFrame = () => {};
  g.fetch = (url: string, init?: RequestInit) => {
    asked.push((init?.method ?? "GET") + " " + url);
    return Promise.resolve(new Response(JSON.stringify({ node: true }), { status: url.startsWith("/api/playlists/") ? 404 : 200 }));
  };
  try {
    installGate();
    const served = servedPlaylist(["sha256:aa"], 2);
    g.__gate.serveGet(PLACE.playlist, served);
    // A held gate holds the node's answers, not this one: it stands for no server event.
    g.__gate.hold();
    const res = await fetch(PLACE.playlist);
    assertEquals([res.status, await res.json()], [200, served]);
    assertEquals(await (await fetch("http://node.local" + PLACE.playlist + "?x=1")).json(), served);
    g.__gate.release();
    assertEquals(await (await fetch("/api/player")).json(), { node: true });
    assertEquals((await fetch(PLACE.playlist, { method: "DELETE" })).status, 404);
    // The page asked for it all the same.
    assertEquals(g.__gate.sent(PLACE.playlist), 3);
    g.__gate.serveGet(PLACE.playlist, null);
    assertEquals((await fetch(PLACE.playlist)).status, 404);
    assertEquals(asked, ["GET /api/player", "DELETE " + PLACE.playlist, "GET " + PLACE.playlist]);
  } finally {
    Object.assign(g, { fetch: kept.fetch, requestAnimationFrame: kept.raf, cancelAnimationFrame: kept.caf });
    delete g.__gate;
  }
});

const series = (rows: number, lines: number, scenario: WorkbenchSeries["scenario"], ms: number[], catalogue: WorkbenchSeries["catalogue"] = "real"): WorkbenchSeries => ({
  target: "workbench",
  rows,
  catalogue,
  lines,
  scenario,
  ms,
});
const result = (label: string, s: WorkbenchSeries[]): WorkbenchResult => ({ label, node: "n", asset: "t", cpuThrottle: 1, at: "now", realTracks: 967, synthetic: "made up", series: s });

Deno.test("the table names each series' playlist and a made-up catalogue, marks a redraw over 16 ms, never a first draw, and says nothing was written", () => {
  const out = table(result("dom", [series(967, 60, "first-draw", [150]), series(967, 1000, "no-change", [120]), series(10000, 60, "cursor-step", [4], "synthetic")])).split("\n");
  assertEquals([out[2].includes("first-draw"), out[2].includes("over"), out[2].endsWith("playlist 60")], [true, false, true]);
  assertEquals([out[3].includes("over 16 ms"), out[3].endsWith("playlist 1000")], [true, true]);
  assertEquals([out[4].includes("10000"), out[4].includes("over"), out[4].endsWith("playlist 60, synthetic catalogue")], [true, false, true]);
  assertEquals(out.slice(5), ["nothing written on n", "made up"]);
});

Deno.test("a comparison pairs series by catalogue length and kind, playlist length and scenario, and holds scroll and End to the budget alone", () => {
  const a = result("dom", [series(967, 60, "no-change", [100]), series(967, 1000, "no-change", [160]), series(10000, 60, "end", [120], "synthetic")]);
  const b = result("utsikt", [series(967, 1000, "no-change", [8]), series(967, 60, "no-change", [10]), series(10000, 60, "end", [40], "synthetic")]);
  const out = compare(a, b).split("\n");
  assertEquals(out.length, 6);
  assertEquals([out[3].includes("no-change"), out[3].includes("0.10x"), out[3].endsWith("playlist 60")], [true, true, true]);
  assertEquals([out[4].includes("0.05x"), out[4].endsWith("playlist 1000")], [true, true]);
  assertEquals([out[5].includes("budget"), out[5].includes("x "), out[5].includes("over 16 ms")], [true, false, true]);
});

Deno.test("a comparison never pairs other playlist lengths or a real catalogue with a made-up one", () => {
  const a = result("dom", [series(1000, 60, "first-draw", [100], "real")]);
  const b = result("utsikt", [series(1000, 1000, "first-draw", [40], "real"), series(1000, 60, "first-draw", [50], "synthetic")]);
  const out = compare(a, b).split("\n");
  assertEquals(out.length, 6);
  assertEquals(out.slice(3).map((l) => l.includes("missing") && !l.includes("x ")), [true, true, true]);
});

Deno.test("a comparison refuses a library file", () => {
  const library = { ...result("library", []), series: [{ target: "library", rows: 967, catalogue: "real", scenario: "end", ms: [2] }] } as unknown as WorkbenchResult;
  throws(() => compare(library, result("utsikt", [])), "library: its series name a target other than the workbench");
});

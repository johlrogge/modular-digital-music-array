// The pure half of the workbench measurement (#274 S4, brief D): where the playlist workbench is
// measured, with which catalogues and made-up playlists, and what the samples say. workbenchRun.ts
// runs a measurement with it; nothing here talks to a node or a browser. Read-only (Joakim, Ludwig
// 1312): the playlist is served to the browser by the harness (gate.ts serveGet), no edit and no
// mark is made, so nothing is written on the node. The catalogues are the library measurement's
// (libraryPlan.ts lengths, syntheticCatalogue); the stats, table and comparison every harness's (results.ts).
import { type Catalogue, type Hash, type Length, lengths } from "./libraryPlan.ts";
import { compare as compareOf, type Judge, type Result, sampleName as sampleNameOf, type Series, table as tableOf } from "./results.ts";

export { BUDGET_MS, RUNS, summarize, WARMUPS } from "./results.ts";

/** The scenarios, in the order each step runs them. */
export const SCENARIOS = ["first-draw", "no-change", "scroll", "end", "cursor-step"] as const;
export type Scenario = (typeof SCENARIOS)[number];

/** One target: the workbench, both panes, as a user on `#/playlist/<name>/edit` gets it. */
export const TARGETS = ["workbench"] as const;
export type Target = (typeof TARGETS)[number];

/** The playlist the harness makes up and serves: a name no person gave (the node is never asked for it). */
export const PLAYLIST_NAME = "mdma-measure-workbench";

/** The panes, as `data-pane` names them. */
export type Pane = "lib" | "pl";

/**
 * Where the workbench is measured, as the probe (workbenchProbe.ts) takes it: the route, the API
 * path of the playlist it loads (the one the gate serves), the element whose DOM its samples watch,
 * each pane's list box, a drawn row in such a box, and the playlist pane's line count.
 *
 * A pane's rows are `rows[pane] + " " + row`, one selector for both builds:
 * - `dom`, before #274 S4.2: workbench.js puts each pane in a `section.wb-pane[data-pane=lib|pl]`
 *   (the pane tabs in `.wb-bar` carry `data-pane` too, but on a button, which holds no list), and
 *   trackList.js narrowedTracks → lists.js pagedList (both deleted in S4.4) drew its `ul.trows`, one `<li data-at>` per
 *   row with a `.trow[data-mid]` (lists.js trackRow), 60 at a time. An unavailable line's `.trow`
 *   has no `data-mid`: the served playlist has none;
 * - `utsikt`, S4.2/S4.3's (the design, #274 S4 section 5): the same sections, each pane a rowPane.ts
 *   `narrowedRows` whose windowed `ul.trows` holds trackRow.ts rows with the same `li[data-at]` and
 *   `.trow[data-mid]`, only the rows on screen drawn.
 * The count is the `.kicker` in the playlist pane's heading (workbench.js `count`: the whole
 * playlist's length, narrowed or not), which stays DOM in both builds (#262 S5).
 */
export interface Place {
  route: string;
  playlist: string;
  region: string;
  rows: Record<Pane, string>;
  row: string;
  count: string;
}

export const PLACE: Place = {
  route: "#/playlist/" + PLAYLIST_NAME + "/edit",
  playlist: "/api/playlists/" + PLAYLIST_NAME,
  region: "#view",
  rows: { lib: '#view [data-pane="lib"] ul.trows', pl: '#view [data-pane="pl"] ul.trows' },
  row: "li[data-at] .trow[data-mid]",
  count: '#view [data-pane="pl"] h2 .kicker',
};

/** Where the page is first opened: away from the workbench, so the playlist is served before it is first asked for. */
export const OPEN_ROUTE = "#/settings";

/** How the workbench is measured: where, its scenarios, the ones that may draw no change, and the ones judged against the frame budget alone. */
export interface TargetPlan {
  name: string;
  place: Place;
  scenarios: readonly Scenario[];
  /** The scenarios whose sample may leave the DOM as it was, if a frame callback ran in it (utsikt reconciles a no-change redraw to the same nodes). */
  mayStayUnchanged: readonly Scenario[];
  /**
   * The scenarios judged against the frame budget alone, never against the other build, and whose
   * sample may change nothing: as the library's (libraryPlan.ts PLAN), the DOM build draws nothing
   * on most scrolls, and End there focuses the last row drawn.
   */
  budgetOnly: readonly Scenario[];
}

export const PLAN: TargetPlan = {
  name: "the playlist workbench",
  place: PLACE,
  scenarios: SCENARIOS,
  mayStayUnchanged: ["no-change"],
  budgetOnly: ["scroll", "end"],
};

/** One sample as the messages name it. */
export const sampleName = (scenario: Scenario, r: number, warmups: number, runs: number): string => sampleNameOf("workbench", scenario, r, warmups, runs);

/* ------------------------------------------------------------ the served playlist and the steps */

/** The made-up playlists' lengths (the design, #274 S4 section 5). */
export const PLAYLIST_LINES = [60, 1000] as const;

/** A playlist as GET /api/playlists/{name} answers it, as far as the workbench reads it. */
export interface Snapshot {
  version: string;
  entries: { status: "Track"; hash: Hash }[];
}

/**
 * The made-up playlist of `lines` lines over the node's tracks (`real`, their hashes in GET
 * /api/tracks's order): each in turn from the one at index `lines` (wrapping), round again when there
 * are fewer (a playlist keeps duplicates). Starting at its length makes playlists of other lengths
 * differ from their first line where the catalogue allows (60 and 1,000 lines over 967 tracks start
 * at 60 and 33); the run checks the pane's line count too. Only the node's own tracks, so a line has
 * its track in every catalogue (a made-up catalogue starts with the node's, libraryPlan.ts
 * syntheticCatalogue). A throw when there is no track.
 */
export function servedPlaylist(real: readonly Hash[], lines: number): Snapshot {
  if (!real.length) throw new Error("the node's catalogue is empty: a made-up playlist has no track to name");
  const hashes = Array.from({ length: lines }, (_, i) => real[(lines + i) % real.length]);
  return { version: "measure-" + lines, entries: hashes.map((hash) => ({ status: "Track" as const, hash })) };
}

/** One step of a run: a catalogue (the library measurement's lengths) with a served playlist of `lines`. */
export interface Step extends Length {
  lines: number;
}

/** The steps: each catalogue length (the node's own, 1,000 and 10,000 made up; shortest first), each with every playlist length. */
export const steps = (realCount: number): Step[] => lengths(realCount).flatMap((len) => PLAYLIST_LINES.map((lines) => ({ ...len, lines })));

/** What the saved result says of the served data. */
export const SYNTHETIC_NOTE =
  "synthetic: every playlist is made up and served to this browser only (GET /api/playlists/" + PLAYLIST_NAME +
  " answered by the harness, the node's tracks in turn); a synthetic catalogue is the library measurement's (the node's tracks, then copies with made-up hashes); nothing is written on the node";

/* ------------------------------------------------------------ results */

/** The samples of one scenario at one step, in ms: `rows` is the catalogue's length, `lines` the playlist's. */
export interface WorkbenchSeries extends Series<Target, Scenario> {
  catalogue: Catalogue;
  lines: number;
}

/** One run, as saved: the samples, the node's own track count, and what the served data is. */
export interface WorkbenchResult extends Result<WorkbenchSeries> {
  realTracks: number;
  synthetic: string;
}

/** How its results read: the workbench's own, every scenario but the first draw held to the frame budget, scroll and End to it alone, paired by catalogue and playlist. */
const JUDGE: Judge<WorkbenchSeries> = {
  targets: TARGETS,
  unknownTarget: "its series name a target other than the workbench: it is no workbench measurement (compare the library's with console-measure-library-compare)",
  budgeted: SCENARIOS.filter((s) => s !== "first-draw"),
  budgetOnly: PLAN.budgetOnly,
  note: (s) => "playlist " + s.lines + (s.catalogue === "synthetic" ? ", synthetic catalogue" : ""),
  pairBy: (s) => s.catalogue + " " + s.lines,
};

/** The result as a table, then what the served data is. */
export const table = (r: WorkbenchResult): string => tableOf(JUDGE, r) + "\nnothing written on " + r.node + "\n" + r.synthetic;

/** Two results side by side, a series only against the same catalogue length and kind, playlist length and scenario; scroll and End against the budget alone. */
export const compare = (a: WorkbenchResult, b: WorkbenchResult): string => compareOf(JUDGE, a, b);

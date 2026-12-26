// The pure half of the library measurement (#274 S3, brief H): where the library's Tracks tab is
// measured, at which lengths, with which made-up catalogue, which track the one-row change marks,
// and what the samples say. libraryRun.ts runs a measurement with it; nothing here talks to a node
// or a browser. The stats, the table and the comparison are every harness's (results.ts).
import { compare as compareOf, type Judge, type Result, sampleName as sampleNameOf, type Series, table as tableOf } from "./results.ts";

export { BUDGET_MS, RUNS, summarize, WARMUPS } from "./results.ts";

/** A track's hash as the console's API speaks it. */
export type Hash = string;

/** A track of GET /api/tracks, as far as the measurement cares; the made-up ones copy every other field. */
export interface ApiTrack {
  hash: Hash;
  title?: string | null;
  added?: string | null;
  marks?: string[];
  [field: string]: unknown;
}

/** The scenarios, in the order each length runs them. */
export const SCENARIOS = ["first-draw", "no-change", "one-row", "sort", "scroll", "end", "no-change-deep"] as const;
export type Scenario = (typeof SCENARIOS)[number];

/** One target: the library's Tracks tab, as a user on `#/library/tracks` gets it. */
export const TARGETS = ["library"] as const;
export type Target = (typeof TARGETS)[number];

/**
 * Where the library is measured, as the probe (libraryProbe.ts) takes it: the route, the element
 * whose DOM its samples watch, the list box that holds its rows, a drawn row in that box, the
 * header button a sort sample clicks, and a row's heart (pressed: class `on`).
 */
export interface Place {
  route: string;
  region: string;
  rows: string;
  row: string;
  sort: string;
  heart: string;
}

/**
 * The rows, as each build draws them; both are the same markup, so one selector reads both:
 * - `dom`, today's (develop): views.js viewLibrary → trackList.js trackList → lists.js pagedList,
 *   whose `ul.trows` holds one `<li data-at>` per row, each with a `.trow[data-mid]` (lists.js trackRow),
 *   60 at a time;
 * - `utsikt`, S3.3's: trackListView.ts, its windowed `ul.trows` of trackRow.ts rows, the same
 *   `li[data-at]` and `.trow[data-mid]`, only the rows on screen drawn.
 */
export const ROWS = {
  dom: "#view ul.trows li[data-at] .trow[data-mid]",
  utsikt: "#view ul.trows li[data-at] .trow[data-mid]",
} as const;

export const PLACE: Place = {
  route: "#/library/tracks",
  region: "#view",
  rows: "#view ul.trows",
  row: "li[data-at] .trow[data-mid]",
  // The title column's sort button: trackList.js draws `.th[data-col=title] button[data-sort]`, and
  // columnHead.ts (brief D) the same `data-col` and `data-sort`.
  sort: '#view [data-col="title"] button[data-sort]',
  // A row's heart: lists.js trackRow's `button.heart-btn`, `on` while the track is liked (its
  // `_msync` repaints it in place on a "marks" event), and trackRow.ts's the same.
  heart: ".heart-btn",
};

/** How the library is measured: where, its scenarios, the ones that may draw no change, and the ones judged against the frame budget alone. */
export interface TargetPlan {
  name: string;
  place: Place;
  scenarios: readonly Scenario[];
  /**
   * The scenarios whose sample may leave the library's DOM as it was, if a frame callback ran in it:
   * utsikt reconciles a no-change redraw to the same nodes (today's DOM build rebuilds the region).
   */
  mayStayUnchanged: readonly Scenario[];
  /**
   * The scenarios judged against the frame budget alone, never against the other build, and whose
   * sample may change nothing and run no frame callback: the DOM build draws nothing on most
   * scrolls (it adds 60 rows only when its sentinel comes near), and End there focuses the last
   * row drawn. Their time is still the time to the paint after the last of what they caused.
   */
  budgetOnly: readonly Scenario[];
}

export const PLAN: TargetPlan = {
  name: "the library's Tracks tab",
  place: PLACE,
  scenarios: SCENARIOS,
  mayStayUnchanged: ["no-change", "no-change-deep"],
  budgetOnly: ["scroll", "end"],
};

/**
 * The row the deep no-change redraw scrolls to before its `player` event (libraryProbe.ts `deep`): a
 * length shorter than this has no deep series. Today's list then draws again every row it paged in
 * on every event; a windowed one only those on screen.
 */
export const DEEP_ROW = 1000;

/** Whether a length of `rows` has the deep no-change redraw. */
export const hasDepth = (rows: number): boolean => rows >= DEEP_ROW;

/** One sample as the messages name it. */
export const sampleName = (scenario: Scenario, r: number, warmups: number, runs: number): string => sampleNameOf("library", scenario, r, warmups, runs);

/* ------------------------------------------------------------ lengths and the made-up catalogue */

/** Whose catalogue a length draws: the node's own, or the made-up one the harness serves to the browser. */
export type Catalogue = "real" | "synthetic";

export interface Length {
  rows: number;
  catalogue: Catalogue;
}

/** The made-up lengths (Joakim, Ludwig 1265): served to the browser only. */
export const SYNTHETIC_ROWS = [1000, 10000] as const;

/** The lengths: the node's own catalogue, then 1,000 and 10,000 made-up rows, shortest first; a made-up one the node's equals is the node's. */
export function lengths(realCount: number): Length[] {
  const real: Length[] = realCount > 0 ? [{ rows: realCount, catalogue: "real" }] : [];
  const made = SYNTHETIC_ROWS.filter((n) => n !== realCount).map((rows): Length => ({ rows, catalogue: "synthetic" }));
  return [...real, ...made].sort((a, b) => a.rows - b.rows);
}

/** What the saved result says of the made-up rows. */
export const SYNTHETIC_NOTE =
  "synthetic: the harness answers the browser's GET /api/tracks with the node's tracks, then copies of them (made-up hashes, a ' · synthetic N' title, added 1970-01-01) up to the length; nothing is written on the node for it";

/**
 * The made-up catalogue of `n` tracks from the node's own (`real`, GET /api/tracks's answer): its
 * first `n` tracks, then copies of them in turn, each with a made-up hash, its title marked, and
 * added before any real track, so the real ones sort first by the default sort (added, newest
 * first) and a one-row change finds one drawn. A copy keeps every other field (artist, album, BPM,
 * marks, the cover URL), so its row costs what a real one does. A throw when there is nothing to
 * copy or a made-up hash is a real one.
 *
 * Sent to the page as source text (gate.ts serveTracks, called with the node's every answer), so it
 * uses nothing from this file's scope.
 */
export function syntheticCatalogue(real: unknown[], n: number): unknown[] {
  const tracks = real as { hash: string; title?: unknown }[];
  if (!tracks.length) throw new Error("the node's catalogue is empty: nothing to copy into a made-up one");
  const out: unknown[] = tracks.slice(0, n);
  const taken = new Set(tracks.map((t) => t.hash));
  for (let i = out.length; i < n; i++) {
    const like = tracks[i % tracks.length];
    const hash = "sha256:5e" + i.toString(16).padStart(62, "0");
    if (taken.has(hash)) throw new Error("a made-up hash is a real track's: " + hash);
    out.push({ ...like, hash, title: String(like.title ?? "Untitled") + " · synthetic " + i, added: "1970-01-01T00:00:00+00:00" });
  }
  return out;
}

/* ------------------------------------------------------------ the one-row change */

/** The mark a one-row change sets and takes off again: Like, the one every node has. */
export const MARK = "liked";

/** A row the library draws: its index in the list (`data-at`) and its track (`data-mid`). */
export interface DrawnRow {
  at: number;
  hash: Hash;
}

/**
 * The track the one-row change marks and unmarks (real calls, Joakim's choice): a row the library
 * draws, from the second drawn row on, whose track is the node's own (never a made-up one, which
 * the node does not have) and not already marked `MARK`, so the unmark puts it back as it was. A
 * throw when no drawn row is such a track.
 */
export function oneRowTrack(drawn: DrawnRow[], real: readonly ApiTrack[]): Hash {
  const byHash = new Map(real.map((t) => [t.hash, t]));
  const rows = drawn.slice().sort((a, b) => a.at - b.at);
  for (const r of rows.slice(1)) {
    const t = byHash.get(r.hash);
    if (t && !(t.marks ?? []).includes(MARK)) return r.hash;
  }
  throw new Error(
    "no row the library draws (" + rows.length + ", from the second) is a track of the node's without the " + MARK + " mark: the one-row change marks one and takes the mark off again",
  );
}

/** The most mark facts a run writes: each length's samples and warm-ups, one call each, and one unmark after an odd count. */
export const markFactsAtMost = (lengthCount: number, warmups: number, runs: number): number => lengthCount * (warmups + runs + ((warmups + runs) % 2));

/* ------------------------------------------------------------ results */

/** The samples of one scenario at one length, in ms, and whose catalogue the length drew. */
export interface LibrarySeries extends Series<Target, Scenario> {
  catalogue: Catalogue;
}

/** One run, as saved: the samples, the node's own track count, what the made-up rows are, and how many mark facts it wrote on the node. */
export interface LibraryResult extends Result<LibrarySeries> {
  realTracks: number;
  synthetic: string;
  markFacts: number;
}

/** How its results read: the library's own, every scenario but the first draw held to the frame budget, scroll and End to it alone, made-up lengths said. */
const JUDGE: Judge<LibrarySeries> = {
  targets: TARGETS,
  unknownTarget: "its series name a target other than the library: it is no library measurement (Up next's compare with console-measure-upnext-compare)",
  budgeted: SCENARIOS.filter((s) => s !== "first-draw"),
  budgetOnly: PLAN.budgetOnly,
  note: (s) => (s.catalogue === "synthetic" ? "synthetic" : ""),
  pairBy: (s) => s.catalogue,
};

/** The result as a table, then what the made-up rows are and how many mark facts the run wrote. */
export const table = (r: LibraryResult): string =>
  tableOf(JUDGE, r) + "\n" + r.markFacts + " mark facts written on " + r.node + " (" + MARK + ", on and off again)\n" + "rows marked synthetic: " + r.synthetic;

/** Two results side by side, a series only against the same target, length, scenario and catalogue (a real series never against a made-up one); scroll and End against the budget alone. */
export const compare = (a: LibraryResult, b: LibraryResult): string => compareOf(JUDGE, a, b);

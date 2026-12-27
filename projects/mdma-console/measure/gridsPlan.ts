// The pure half of the library grids' measurement (#262 S5.2's baseline, the design's section 5):
// where the library's Albums tab is measured, with which catalogues, what its catalogue event
// changes, and what the samples say. gridsRun.ts runs a measurement with it; nothing here talks to a
// node or a browser. Read-only: the catalogues are the library measurement's (libraryPlan.ts lengths,
// syntheticCatalogue), served to the browser only, and the narrowing only asks; nothing is written on
// the node. The stats, the table and the comparison are every harness's (results.ts).
import { type Catalogue, type Length, lengths } from "./libraryPlan.ts";
import { compare as compareOf, type Judge, sampleName as sampleNameOf, type Series, table as tableOf } from "./results.ts";
import type { ReadOnlyResult, SampleRule } from "./runKit.ts";

export { BUDGET_MS, RUNS, summarize, WARMUPS } from "./results.ts";

/**
 * The scenarios, in the order each length runs them (the design, #262 section 5):
 * - first draw: the tab switch from Tracks to Albums;
 * - catalogue: a new catalogue arriving (core.js loadCatalogue, "tracks"), one album's artist changed;
 * - narrowing: the bar's answer for a word typed in it;
 * - no-change: a `player` event, which should draw nothing in the grid.
 */
export const SCENARIOS = ["first-draw", "catalogue", "narrowing", "no-change"] as const;
export type Scenario = (typeof SCENARIOS)[number];

/** One target: the library's Albums tab, as a user on `#/library/albums` gets it. */
export const TARGETS = ["albums"] as const;
export type Target = (typeof TARGETS)[number];

/**
 * Where the grid is measured, as the probe (gridsProbe.ts) takes it: the route, the tab a first draw
 * switches from, the element whose DOM its samples watch, a card and its name and artist, the
 * narrowing bar's text field, and the API paths of the catalogue and of the narrowing's answer.
 */
export interface Place {
  route: string;
  from: string;
  region: string;
  card: string;
  name: string;
  meta: string;
  input: string;
  tracks: string;
  match: string;
}

/**
 * Today's grid: views.js viewLibrary puts a `div.grid` in its region, with one lists.js `card()`
 * (albumCard) per album: an `a.card` holding the art, the name in `.t` and the artist in `.m`, at most
 * GRID_LIMIT (120) of them. S5.2 makes the cards listViews.ts views with no visible change (the
 * design, section 2). To be measured by this harness, the S5.2 build must keep:
 * - each card an `a.card` under a `.grid` in `#view`;
 * - `.t` holding exactly the album's name (a catalogue event finds its album by it, and the
 *   narrowing types it);
 * - `.m` ending with the album's artist (a catalogue event checks the changed artist there);
 * - the cards sorted, so the first two are the same albums from sample to sample;
 * - the narrowing field at `#view input[type="search"]`, its `input` event narrowing (S5.3a draws the
 *   bar as a root with the same field);
 * - the exports the probe uses: core.js `store` (`order`, `nb`), `loadCatalogue`, `renderRoute` and
 *   `emit`; narrow.js `LIBRARY_KEY` and `clearNarrowing`.
 */
export const PLACE: Place = {
  route: "#/library/albums",
  from: "#/library/tracks",
  region: "#view",
  card: "#view .grid a.card",
  name: ".t",
  meta: ".m",
  input: '#view input[type="search"]',
  tracks: "/api/tracks",
  match: "/api/library/match",
};

/** How the grid is measured: where, its scenarios, and the ones whose sample may draw nothing. */
export interface TargetPlan {
  name: string;
  place: Place;
  scenarios: readonly Scenario[];
  /**
   * The scenarios whose sample may change nothing in the view and run no frame callback either. Only
   * the player event: today's grid draws itself anew on every one (views.js, for a play button that
   * no longer depends on the player), the bug S5.1/S5.2 fix, and a utsikt grid that does not hear the
   * player asks for no frame at all. The table says in how many samples the DOM changed.
   */
  mayDrawNothing: readonly Scenario[];
}

export const PLAN: TargetPlan = {
  name: "the library's Albums tab",
  place: PLACE,
  scenarios: SCENARIOS,
  mayDrawNothing: ["no-change"],
};

/** What a scenario's samples must show (runKit.ts judged): every one but the player event must change the grid's view. */
export const rule = (scenario: Scenario): SampleRule => ({
  name: PLAN.name,
  rows: "album card",
  mayStayUnchanged: false,
  mayDrawNothing: PLAN.mayDrawNothing.includes(scenario),
});

/** One sample as the messages name it. */
export const sampleName = (scenario: Scenario, r: number, warmups: number, runs: number): string => sampleNameOf("albums", scenario, r, warmups, runs);

/* ------------------------------------------------------------ the catalogues and the change */

/** The steps: the library measurement's lengths (the node's catalogue, then 1,000 and 10,000 made-up tracks). */
export const steps: (realCount: number) => Length[] = lengths;

/** What a catalogue event adds to the changed album's artist. */
export const CHANGED_ARTIST = " · measured";

/**
 * The catalogue `tracks` with every track of `album` given its artist and CHANGED_ARTIST when `on`
 * (the album's card then shows that artist), or as it is when off. A catalogue event serves it on
 * and off in turn, so each changes one card. A throw when no track is of the album.
 *
 * Sent to the page as source text (gridsProbe.ts serves it through gate.ts serveTracks), so it uses
 * nothing from this file's scope: the suffix is CHANGED_ARTIST's, written out.
 */
export function changedCatalogue(tracks: unknown[], album: string, on: boolean): unknown[] {
  if (!on) return tracks;
  let hit = 0;
  const out = (tracks as { album?: unknown; artist?: unknown }[]).map((t) => {
    if (t.album !== album) return t;
    hit++;
    return { ...t, artist: String(t.artist ?? "") + " · measured" };
  });
  if (!hit) throw new Error("no track of the album " + album + " to change in the catalogue");
  return out;
}

/** What the saved result says of the served data. */
export const SYNTHETIC_NOTE =
  "synthetic: the catalogues are the library measurement's (the node's tracks, then copies with made-up hashes and the same albums), served to this browser only; " +
  "a catalogue event serves one again with one album's artist marked '" + CHANGED_ARTIST + "', every other sample; the narrowing's answer is the node's own (its tracks only); nothing is written on the node";

/** A card as the probe reads it: the album's name and the artist under it. */
export interface Card {
  name: string;
  meta: string;
}

/**
 * The album a catalogue event changes (the first card's) and the word a narrowing types (the next
 * album's name: the grid narrows to it and keeps its card). A throw when the grid has fewer than two
 * albums with a name.
 */
export function gridChoices(cards: readonly Card[]): { album: string; word: string } {
  const names = [...new Set(cards.map((c) => c.name).filter((n) => n !== ""))];
  if (names.length < 2) {
    throw new Error(
      "the Albums tab draws " + cards.length + " cards of " + names.length + " named album" + (names.length === 1 ? "" : "s") +
        ": a catalogue event changes one, and the narrowing narrows to another",
    );
  }
  return { album: names[0], word: names[1] };
}

/* ------------------------------------------------------------ results */

/** The samples of one scenario at one length, in ms, whose catalogue the length drew, and how many of them changed the DOM. */
export interface GridsSeries extends Series<Target, Scenario> {
  catalogue: Catalogue;
  changed: number;
}

export type GridsResult = ReadOnlyResult<GridsSeries>;

/** How its results read: the grid's own, every scenario but the first draw held to the frame budget, paired by catalogue, the player event's changes said. */
const JUDGE: Judge<GridsSeries> = {
  targets: TARGETS,
  unknownTarget: "its series name a target other than the albums grid: it is no grids measurement (compare the library's with console-measure-library-compare)",
  budgeted: SCENARIOS.filter((s) => s !== "first-draw"),
  note: (s) =>
    [s.catalogue === "synthetic" ? "synthetic" : "", PLAN.mayDrawNothing.includes(s.scenario) ? "DOM changed in " + s.changed + " of " + s.ms.length : ""]
      .filter(Boolean).join(", "),
  pairBy: (s) => s.catalogue,
};

/** The result as a table, then that nothing was written and what the served data is. */
export const table = (r: GridsResult): string => tableOf(JUDGE, r) + "\nnothing written on " + r.node + "\n" + r.synthetic;

/** Two results side by side, a series only against the same length, scenario and catalogue kind. */
export const compare = (a: GridsResult, b: GridsResult): string => compareOf(JUDGE, a, b);

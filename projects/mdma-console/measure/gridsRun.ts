// One measurement of a node's library grids (#262 S5.2's baseline): refuse, connect, measure. The node
// is spoken to over HTTP and only read: its player, its catalogue (runKit.ts readOnlyRun), and through
// the page the narrowing's answers. The page through a `GridsDriver` (grids.ts drives the console's
// page in headless Chromium; the tests a stub). The catalogues, and the one album changed in them,
// are served to the browser only (gridsPlan.ts changedCatalogue, gate.ts serveTracks), so nothing is
// written on the node, and there is nothing to put back there.
import type { Drawn } from "./gate.ts";
import { type Card, CHANGED_ARTIST, gridChoices, type GridsResult, type GridsSeries, PLAN, rule, sampleName, type Scenario, steps, SYNTHETIC_NOTE } from "./gridsPlan.ts";
import type { Timed } from "./gridsProbe.ts";
import type { Length } from "./libraryPlan.ts";
import { type ReadOnlyEnv, readOnlyRun, type Sampled, sampled } from "./runKit.ts";

/** The console's page, as the run uses it (gridsProbe.ts). */
export interface GridsDriver {
  /** Wait until the page holds the node's catalogue; the console's asset tag. */
  ready(catalogueLength: number): Promise<string>;
  /** The made-up catalogue of `rows` tracks served to the browser and loaded (null: the node's own); the page's track count. */
  catalogue(rows: number | null): Promise<number>;
  show(): Promise<void>;
  /** Not timed: the Albums tab mounted anew at the top, its bar empty, its cards drawn. */
  top(): Promise<void>;
  firstDraw(): Promise<Drawn>;
  /** The catalogue loaded again with `album`'s artist changed (`on`) or back, timed from its answer. */
  catalogueEvent(album: string, on: boolean): Promise<Timed>;
  /** `text` typed in the empty bar, timed from the node's answer. */
  narrowing(text: string): Promise<Timed>;
  noChange(): Promise<Drawn>;
  calm(): Promise<void>;
  drawnCards(): Promise<Card[]>;
}

export type GridsEnv = ReadOnlyEnv<GridsDriver>;

/** Measure `env.node`'s Albums tab: the result (saved, partial when a length failed), or a throw. */
export function measureGrids(env: GridsEnv): Promise<GridsResult | null> {
  return readOnlyRun<GridsDriver, Length, GridsSeries>(env, {
    name: "grids",
    calls: {
      ready: "waiting for the page",
      catalogue: "loading the catalogue",
      show: "showing the Albums tab",
      top: "going to the top",
      firstDraw: "a first draw",
      catalogueEvent: "a catalogue event",
      narrowing: "a narrowing",
      noChange: "a no-change redraw",
      calm: "waiting for the page to go quiet",
      drawnCards: "reading the drawn cards",
    },
    says: "the catalogues, and the album a catalogue event changes, are served to the browser only; nothing is written on " + env.node,
    synthetic: SYNTHETIC_NOTE,
    steps,
    where: (len) => len.rows + " rows",
    measure: (page, _real, len, series) => measureLength(env, page, len, series),
  });
}

/** A timed call's sample, or a throw when the node did not take its request. */
function took(t: Timed, name: string): Timed {
  if (!t.ok) throw new Error(name + ": the node did not take its request (no 2xx)");
  return t;
}

/** Measure every scenario at one length, each one's samples added to `series` as it ends: a failure later keeps them (the partial file). */
async function measureLength(env: GridsEnv, page: GridsDriver, len: Length, series: GridsSeries[]): Promise<void> {
  const rows = await page.catalogue(len.catalogue === "real" ? null : len.rows);
  if (rows !== len.rows) throw new Error("the page holds " + rows + " tracks where " + len.rows + " (" + len.catalogue + ") were served");
  env.log("albums: " + len.rows + " rows (" + len.catalogue + ")");
  await page.show();
  await page.top();
  const { album, word } = gridChoices(await page.drawnCards());
  const name = (scenario: Scenario, r: number) => sampleName(scenario, r, env.warmups, env.runs);

  /** A catalogue event, and the card of `album` showing what it served: its artist changed (`on`) or back. */
  const catalogueEvent = async (on: boolean, called: string) => {
    const t = took(await page.catalogueEvent(album, on), called);
    await page.calm();
    const card = (await page.drawnCards()).find((c) => c.name === album);
    if (!card || card.meta.endsWith(CHANGED_ARTIST) !== on) {
      throw new Error(
        called + " left the card of " + album + (card ? " showing " + JSON.stringify(card.meta) : " undrawn") + ": the grid did not draw the catalogue with its artist " +
          (on ? "changed" : "back"),
      );
    }
    return t;
  };
  // Every sample starts from a fresh top (the tab mounted anew, the bar empty): a narrowing left the
  // grid narrowed, and each sample must change what the one before it left.
  const from = (sample: (r: number) => Promise<Sampled>) => async (r: number) => {
    await page.top();
    return sample(r);
  };
  const SAMPLES: Record<Scenario, (r: number) => Promise<Sampled>> = {
    "first-draw": from(() => page.firstDraw()),
    catalogue: from((r) => catalogueEvent(r % 2 === 0, name("catalogue", r))),
    narrowing: from(async (r) => {
      const t = took(await page.narrowing(word), name("narrowing", r));
      await page.calm();
      const now = await page.drawnCards();
      if (!now.some((c) => c.name === word)) throw new Error(name("narrowing", r) + " narrowed to " + JSON.stringify(word) + " but drew " + now.length + " cards and none of " + word);
      return t;
    }),
    "no-change": from(() => page.noChange()),
  };
  for (const scenario of PLAN.scenarios) {
    const { ms, changed } = await sampled(env, () => page.calm(), rule(scenario), (r) => name(scenario, r), SAMPLES[scenario]);
    series.push({ target: "albums", rows: len.rows, catalogue: len.catalogue, scenario, ms, changed });
    env.log("  albums " + scenario + " done" + (PLAN.mayDrawNothing.includes(scenario) ? ": the DOM changed in " + changed + " of " + ms.length + " kept samples" : ""));
    // An odd count left the album changed: back again before the next scenario, not timed.
    if (scenario === "catalogue" && (env.warmups + env.runs) % 2 === 1) {
      await page.top();
      await catalogueEvent(false, "the catalogue event putting " + album + " back");
    }
  }
}

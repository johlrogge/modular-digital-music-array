// The page side of the library grids' measurement (#262 S5.2's baseline): `installGridsProbe`, sent to
// the console's page as source text (`String(fn)`), so it may use nothing from this file's scope. It
// runs once the page has loaded, as `window.__grids`, over the gate (gate.ts: the hold, the frame
// watch, the sample, the timed calls, `calm` and the served catalogue). It imports the console's
// modules from the URL the page loaded them from (so it shares their store and event bus) and times
// what the console does: it never draws a card itself, and it writes nothing on the node.
//
// A sample watches the library's view (gridsPlan.ts PLACE, `#view`) from its start to the paint after
// the last of what its call caused (gate.ts `sample`):
// - first draw: from the Tracks tab, the router mounting `#/library/albums`, as the Albums tab's
//   link does (it sets the hash; the router draws on the hashchange);
// - catalogue: the console's own core.js loadCatalogue, the path every catalogue reload takes,
//   timed from its answer (gate.ts `arm`): the store takes it and "tracks" fires. The gate serves it
//   with one album's artist changed or back (gridsPlan.ts changedCatalogue), so one card changes;
// - narrowing: a word typed in the bar (its `input` event), timed from the answer of the request the
//   bar sends after its debounce. narrow.js keeps its answers by query; a "tracks" event, sent
//   before the sample, clears them (what it does for a new catalogue), so the answer is always asked for;
// - no-change: a `player` event, which every mute or state change sends.
import type { Drawn, Gate, Watch } from "./gate.ts";
import type { Card, Place } from "./gridsPlan.ts";

/** What a timed call gave: its sample, and whether the node took the request (a 2xx). */
export interface Timed extends Drawn {
  ok: boolean;
}

/** The probe's methods, as the harness calls them through `window.__grids`. */
export interface GridsProbe {
  ready(catalogueLength: number): Promise<{ asset: string }>;
  /**
   * Answer GET /api/tracks with `serve(the node's answer, rows)` from now on (null rows: the node's
   * answer as it is), and load the catalogue again as the console does; the page's track count after.
   * `change` is what a catalogue event serves on top (gridsPlan.ts changedCatalogue).
   */
  catalogue(rows: number | null, serve: (real: unknown[], n: number) => unknown[], change: (tracks: unknown[], album: string, on: boolean) => unknown[]): Promise<number>;
  /** Go to the Albums tab, as a link does, and wait for its first card. */
  show(): Promise<void>;
  /**
   * Not timed: the Albums tab mounted anew at the top of the page, with an empty bar, its cards
   * drawn, then quiet. Every sample starts here.
   */
  top(): Promise<void>;
  /** Not timed: the Tracks tab; then timed: the switch to the Albums tab. */
  firstDraw(): Promise<Drawn>;
  /** The catalogue loaded again with `album`'s artist changed (`on`) or not, timed from its answer. */
  catalogueEvent(album: string, on: boolean): Promise<Timed>;
  /** `text` typed in the empty bar, timed from the answer to the request it makes. */
  narrowing(text: string): Promise<Timed>;
  noChange(): Promise<Drawn>;
  calm(): Promise<void>;
  drawnCards(): Card[];
}

// deno-lint-ignore no-explicit-any
type Any = any;

export async function installGridsProbe(place: Place): Promise<string> {
  const w = globalThis as Any;
  const gate: Gate = w.__gate;
  if (!gate) throw new Error("no gate in the page: it must be installed before the page loads");
  const app = document.querySelector('script[type="module"][src*="/js/app.js"]') as HTMLScriptElement | null;
  if (!app) throw new Error("no app.js script: is this the console's page?");
  const base = app.src.replace(/app\.js(\?.*)?$/, "");
  const asset = (app.src.match(/\/static\/([^/]+)\/js\//) || [])[1] || "unknown";
  const core: Any = await import(base + "core.js");
  const router: Any = await import(base + "router.js");
  const narrow: Any = await import(base + "narrow.js");
  const store = core.store;
  const KEY: string = narrow.LIBRARY_KEY;
  if (typeof KEY !== "string") throw new Error("narrow.js exports no LIBRARY_KEY: the probe cannot empty the library's bar");
  // Paints a `show` or `top` may take before the grid is called not drawn.
  const MAX_FRAMES = 1000;
  // How long a timed call may take to send its request: the bar asks after a 120 ms debounce.
  const SEND_MS = 2000;
  const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));
  const nextPaint = () => new Promise<void>((r) => gate.afterPaint(r));
  const cards = () => [...document.querySelectorAll<HTMLElement>(place.card)];
  const watched = (): Watch => ({
    box: document.querySelector(place.region),
    region: place.region,
    missing: "no albums grid to watch: " + place.region + " is not on the page",
    drew: () => cards().length > 0,
  });
  const sample = (start: () => void) => gate.sample(watched, start);
  const go = (route: string) => {
    history.replaceState(null, "", route);
    router.renderRoute();
  };
  /** Wait for a card; a throw when none comes. */
  const cardsDrawn = async () => {
    for (let i = 0; i < MAX_FRAMES && !cards().length; i++) await nextPaint();
    if (!cards().length) throw new Error("the Albums tab drew no card (" + place.card + ") at " + place.route);
  };
  /** What the gate serves for GET /api/tracks: the length's catalogue, and the change a catalogue event put on it. */
  let served: { rows: number | null; serve: (real: unknown[], n: number) => unknown[]; change: (tracks: unknown[], album: string, on: boolean) => unknown[] } | null = null;
  /**
   * `call`, timed from the answer to its request to `path` (gate.ts `arm`): a throw when it sends
   * none within SEND_MS (an answer the console kept), or when the request got no answer.
   */
  const timed = async (path: string, what: string, call: () => void): Promise<Timed> => {
    const before = gate.sent(path);
    const outcome = gate.arm(path, watched, what);
    call();
    const t0 = performance.now();
    while (gate.sent(path) === before && performance.now() - t0 < SEND_MS) await sleep(10);
    if (gate.sent(path) === before) {
      gate.disarm();
      throw new Error(what + " sent no request to " + path + " in " + SEND_MS / 1000 + " s");
    }
    const o = await outcome;
    gate.disarm();
    if ("error" in o) throw new Error(o.error);
    return { ...o.drawn, ok: o.took };
  };

  const probe: GridsProbe = {
    async ready(catalogueLength) {
      for (let i = 0; i < 300; i++) {
        if (store.order.length === catalogueLength && document.querySelector(place.region)) return { asset };
        await sleep(100);
      }
      throw new Error("the page did not load the catalogue (" + store.order.length + " of " + catalogueLength + ") in 30 s");
    },
    async catalogue(rows, serve, change) {
      served = { rows, serve, change };
      gate.serveTracks(rows === null ? null : (real) => serve(real, rows));
      await core.loadCatalogue();
      await gate.calm();
      return store.order.length;
    },
    async show() {
      if (location.hash !== place.route) {
        const changed = new Promise<void>((r) => window.addEventListener("hashchange", () => r(), { once: true }));
        location.hash = place.route;
        await changed;
      }
      await cardsDrawn();
    },
    async top() {
      window.scrollTo(0, 0);
      if (store.nb[KEY]) narrow.clearNarrowing(KEY);
      go(place.route);
      await gate.calm();
      await cardsDrawn();
      await gate.calm();
    },
    async firstDraw() {
      go(place.from);
      await gate.calm();
      if (cards().length) throw new Error("cards are drawn at " + place.from + ": the switch to " + place.route + " would not draw them anew");
      history.replaceState(null, "", place.route);
      return sample(() => router.renderRoute());
    },
    catalogueEvent(album, on) {
      const s = served;
      if (!s) return Promise.reject(new Error("no catalogue served yet: catalogue() first"));
      gate.serveTracks((real) => s.change(s.rows === null ? real : s.serve(real, s.rows), album, on));
      return timed(place.tracks, "the catalogue", () => void core.loadCatalogue());
    },
    async narrowing(text) {
      // Its answers forgotten (the bar is drawn again for it, so the field is found after).
      core.emit("tracks");
      await gate.calm();
      const input = document.querySelector(place.input) as HTMLInputElement | null;
      if (!input) throw new Error("no narrowing field (" + place.input + ") on the page");
      if (store.nb[KEY]) throw new Error("the bar already holds " + JSON.stringify(store.nb[KEY]) + ": a narrowing starts from an empty bar");
      return timed(place.match, "the narrowing", () => {
        input.value = text;
        input.dispatchEvent(new Event("input", { bubbles: true }));
      });
    },
    noChange: () => sample(() => core.emit("player")),
    calm: () => gate.calm(),
    drawnCards: () =>
      cards().map((c) => ({
        name: c.querySelector(place.name)?.textContent ?? "",
        meta: c.querySelector(place.meta)?.textContent ?? "",
      })),
  };
  w.__grids = probe;
  return asset;
}

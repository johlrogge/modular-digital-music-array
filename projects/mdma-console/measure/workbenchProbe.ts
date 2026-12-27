// The page side of the workbench measurement (#274 S4, brief D): `installWorkbenchProbe`, sent to the
// console's page as source text (`String(fn)`), so it may use nothing from this file's scope. It runs
// once the page has loaded, as `window.__workbench`, over the gate (gate.ts: the hold, the frame
// watch, the sample, `calm`, the served catalogue and the served playlist). It imports the console's
// modules from the URL the page loaded them from (so it shares their store and event bus) and times
// what the console does: it never draws a row itself, and it never edits or marks anything.
//
// A sample watches the workbench's region (workbenchPlan.ts PLACE, `#view`) from its start to the
// paint after the last of what its call caused (gate.ts `sample`):
// - first draw: the router mounting `#/playlist/<name>/edit` anew, the playlist's load included (the
//   gate answers it at once: no node is in its time);
// - no-change: a `player` event, which every mute or state change sends;
// - scroll: the page scrolled one viewport down (both panes follow the page's scroll);
// - End: an End keydown on the focused library row;
// - cursor step: an ArrowDown keydown on the focused playlist row: the focus moves to the next line
//   and the insertion cursor follows it (ADR-062 section 2).
// The keys are dispatched in the page so the sample starts with them (trackRow.ts reads only the
// key; no default action is wanted).
import type { Drawn, Gate, Watch } from "./gate.ts";
import type { DrawnRow } from "./libraryPlan.ts";
import type { Pane, Place, Snapshot } from "./workbenchPlan.ts";

/** The probe's methods, as the harness calls them through `window.__workbench`. */
export interface WorkbenchProbe {
  ready(catalogueLength: number): Promise<{ asset: string }>;
  /**
   * Answer GET /api/tracks with `serve(the node's answer, rows)` from now on (null rows: the node's
   * answer as it is), and load the catalogue again as the console does; the page's track count after.
   */
  catalogue(rows: number | null, serve: (real: unknown[], n: number) => unknown[]): Promise<number>;
  /** Answer GET of the place's playlist with `snapshot` from now on, in the page (gate.ts serveGet): the node is never asked; null: the node answers again. */
  playlist(snapshot: Snapshot | null): void;
  /** Go to the workbench, as a link does, and wait for a row in each pane. */
  show(): Promise<void>;
  firstDraw(): Promise<Drawn>;
  noChange(): Promise<Drawn>;
  /**
   * Not timed: the workbench mounted anew at the top of the page (each pane's first page of rows
   * only, as a first visit draws it), the focus on the first row of `pane`, then quiet. Every
   * sample that starts here starts from the same page.
   */
  top(pane: Pane): Promise<void>;
  /** One viewport down; a throw when the page did not move. */
  scroll(): Promise<Drawn>;
  /** End on the focused library row. */
  end(): Promise<Drawn>;
  /** ArrowDown on the focused playlist row; a throw when the focus stayed where it was. */
  step(): Promise<Drawn>;
  calm(): Promise<void>;
  drawnRows(pane: Pane): DrawnRow[];
  /** The playlist's length as the playlist pane's heading says it; a throw when it says none. */
  lines(): number;
}

// deno-lint-ignore no-explicit-any
type Any = any;

export async function installWorkbenchProbe(place: Place): Promise<string> {
  const w = globalThis as Any;
  const gate: Gate = w.__gate;
  if (!gate) throw new Error("no gate in the page: it must be installed before the page loads");
  const app = document.querySelector('script[type="module"][src*="/js/app.js"]') as HTMLScriptElement | null;
  if (!app) throw new Error("no app.js script: is this the console's page?");
  const base = app.src.replace(/app\.js(\?.*)?$/, "");
  const asset = (app.src.match(/\/static\/([^/]+)\/js\//) || [])[1] || "unknown";
  const core: Any = await import(base + "core.js");
  const router: Any = await import(base + "router.js");
  const store = core.store;
  // Paints a `show` or `top` may take before the workbench is called not drawn.
  const MAX_FRAMES = 1000;
  const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));
  const nextPaint = () => new Promise<void>((r) => gate.afterPaint(r));
  const PANES: Pane[] = ["lib", "pl"];
  const rowsBox = (pane: Pane) => document.querySelector(place.rows[pane]) as Element | null;
  const firstRow = (pane: Pane) => (rowsBox(pane)?.querySelector(place.row) ?? null) as HTMLElement | null;
  const drawn = () => PANES.every((p) => !!firstRow(p));
  const watched = (): Watch => ({
    box: document.querySelector(place.region),
    region: place.region,
    missing: "no workbench to watch: " + place.region + " is not on the page",
    drew: drawn,
  });
  const sample = (start: () => void) => gate.sample(watched, start);
  /** Wait for a row in each pane; a throw naming the pane that drew none. */
  const rowsDrawn = async () => {
    for (let i = 0; i < MAX_FRAMES && !drawn(); i++) await nextPaint();
    const none = PANES.filter((p) => !firstRow(p));
    if (none.length) throw new Error("the workbench drew no row in " + none.map((p) => place.rows[p] + " " + place.row).join(" or ") + " at " + place.route);
  };
  /** The focused row, if it is a row of `pane`. */
  const focusedIn = (pane: Pane) => {
    const a = document.activeElement as HTMLElement | null;
    const row = a && a.closest(".trow");
    const box = rowsBox(pane);
    return row && box && box.contains(row) ? (row as HTMLElement) : null;
  };
  const atOf = (row: Element) => Number((row.closest("li[data-at]") as HTMLElement).dataset.at);
  const press = (row: HTMLElement, key: string) => row.dispatchEvent(new KeyboardEvent("keydown", { key, code: key, bubbles: true, cancelable: true }));

  const probe: WorkbenchProbe = {
    async ready(catalogueLength) {
      for (let i = 0; i < 300; i++) {
        if (store.order.length === catalogueLength && document.querySelector(place.region)) return { asset };
        await sleep(100);
      }
      throw new Error("the page did not load the catalogue (" + store.order.length + " of " + catalogueLength + ") in 30 s");
    },
    async catalogue(rows, serve) {
      gate.serveTracks(rows === null ? null : (real) => serve(real, rows));
      await core.loadCatalogue();
      await gate.calm();
      return store.order.length;
    },
    playlist: (snapshot) => gate.serveGet(place.playlist, snapshot),
    async show() {
      if (location.hash !== place.route) {
        const changed = new Promise<void>((r) => window.addEventListener("hashchange", () => r(), { once: true }));
        location.hash = place.route;
        await changed;
      }
      await rowsDrawn();
    },
    firstDraw() {
      history.replaceState(null, "", place.route);
      return sample(() => router.renderRoute());
    },
    noChange: () => sample(() => core.emit("player")),
    async top(pane) {
      window.scrollTo(0, 0);
      history.replaceState(null, "", place.route);
      router.renderRoute();
      await gate.calm();
      await rowsDrawn();
      (firstRow(pane) as HTMLElement).focus({ preventScroll: true });
      await gate.calm();
    },
    async scroll() {
      const y = window.scrollY;
      const d = await sample(() => window.scrollBy(0, window.innerHeight));
      if (window.scrollY === y) throw new Error("the scroll moved nothing: the page stayed at " + y + " px");
      return d;
    },
    end() {
      const row = focusedIn("lib");
      if (!row) return Promise.reject(new Error("no focused library row for End"));
      return sample(() => press(row, "End"));
    },
    async step() {
      const row = focusedIn("pl");
      if (!row) throw new Error("no focused playlist row for the cursor step");
      const was = atOf(row);
      const d = await sample(() => press(row, "ArrowDown"));
      const now = focusedIn("pl");
      if (!now) throw new Error("the cursor step took the focus off the playlist, from its line " + was);
      if (atOf(now) === was) throw new Error("the cursor step moved nothing: the focus stayed on playlist line " + was);
      return d;
    },
    calm: () => gate.calm(),
    drawnRows(pane) {
      const box = rowsBox(pane);
      if (!box) throw new Error("no workbench rows to read: " + place.rows[pane] + " is not on the page");
      return [...box.querySelectorAll<HTMLElement>(place.row)].map((row) => ({ at: atOf(row), hash: row.dataset.mid as string }));
    },
    lines() {
      const text = document.querySelector(place.count)?.textContent ?? "";
      if (!/^\d+$/.test(text.trim())) throw new Error("no line count in " + place.count + ": " + JSON.stringify(text));
      return Number(text.trim());
    },
  };
  w.__workbench = probe;
  return asset;
}

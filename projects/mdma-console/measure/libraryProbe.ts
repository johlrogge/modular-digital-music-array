// The page side of the library measurement (#274 S3): `installLibraryProbe`, sent to the console's
// page as source text (`String(fn)`), so it may use nothing from this file's scope. It runs once the
// page has loaded, as `window.__library`, over the gate (gate.ts: the hold, the frame watch, the
// sample, the timed calls, `calm` and the served catalogue). It imports the console's modules from
// the URL the page loaded them from (so it shares their store and event bus) and times what the
// console does: it never draws a row itself.
//
// A sample watches the library's region (libraryPlan.ts PLACE, `#view`) from its start to the paint
// after the last of what its call caused (gate.ts `sample`):
// - first draw: the router mounting `#/library/tracks` anew;
// - no-change: a `player` event, which every mute or state change sends;
// - one-row: a real mark or unmark of one drawn track through the console's own actions.mark and
//   actions.unmark (POST /api/marks), the path a row's heart takes; timed from its answer, as an
//   edit is in Up next's probe (gate.ts `arm`). The answer carries the track as it is now: core.js
//   puts it in the store and fires "marks", and the row's heart is drawn again in place;
//   the catalogue is not loaded again. Only a Facts event of the owned log makes core.js reload it
//   (2 s after the last one), and on a node none reaches the page today: the console's event bridge
//   dials playback's events.sock, not the gateway's, which is where ACID's events are relayed;
// - sort: a click on the title column's sort button;
// - scroll: the page scrolled one viewport down (the library follows the page's scroll);
// - End: an End keydown on the focused row, dispatched in the page so the sample starts with it
//   (trackRow.ts reads only its key; no default action is wanted);
// - no-change deep: a `player` event with the page scrolled to a fixed row (`deep`): the DOM list
//   drew again every row it had paged in (trackList.js redrawList, deleted in #274 S4.4), which a
//   windowed list does not.
import type { Drawn, Gate, Heard, Watch } from "./gate.ts";
import type { DrawnRow, Place } from "./libraryPlan.ts";

/** What the probe answers for a mark or unmark. */
export interface MarkAnswer {
  /** Whether the console took the call: the node answered 2xx and no error. */
  ok: boolean;
  /** The track's marks in the page afterwards (the node's answer applied). */
  marks: string[];
  ms: number | null;
  changed: boolean | null;
  framed: boolean | null;
}

/** What a mark left in the page (`settle`). */
export interface Settled {
  /** Whether the row of the track is drawn and its heart shows the mark as asked (pressed for a mark). */
  painted: boolean;
  /** The Facts events of the owned log the console was handed since the mark was sent: each makes core.js reload the catalogue. */
  facts: number;
  /** Whether the catalogue was loaded again since the mark was sent. */
  reloaded: boolean;
}

/** The sort the page holds (store.sort). */
export interface Sort {
  by: string;
  dir: string;
}

/** The probe's methods, as the harness calls them through `window.__library`. */
export interface LibraryProbe {
  ready(catalogueLength: number): Promise<{ asset: string }>;
  /**
   * Answer GET /api/tracks with `serve(the node's answer, rows)` from now on (null rows: the node's
   * answer as it is), and load the catalogue again as the console does; the page's track count after.
   */
  catalogue(rows: number | null, serve: (real: unknown[], n: number) => unknown[]): Promise<number>;
  /** Go to the library's Tracks tab, as a link does, and wait for its first row. */
  show(): Promise<void>;
  firstDraw(): Promise<Drawn>;
  noChange(): Promise<Drawn>;
  /** Mark (`on`) or unmark `hash` with the mark through the console's own action; timed from its answer when `timed`. */
  mark(hash: string, mark: string, on: boolean, timed: boolean): Promise<MarkAnswer>;
  /**
   * After the last mark of `hash`: whether its row's heart shows it `on`; then, if a Facts event of the
   * owned log reached the console since that mark was sent, a wait for the catalogue reload it brings
   * (up to 5 s); then for the page to go quiet.
   */
  settle(hash: string, on: boolean): Promise<Settled>;
  sortNow(): Sort;
  setSort(sort: Sort): Promise<void>;
  sort(): Promise<Drawn>;
  /**
   * Not timed: the library mounted anew at the top of the page (its first page of rows only, as a
   * first visit draws it), the focus on its first row, then quiet. Every sample that starts here
   * starts from the same page: End and scroll page rows in, and a page left scrolled down makes the
   * next draw page rows in up to where it is.
   */
  top(): Promise<void>;
  scroll(): Promise<Drawn>;
  end(): Promise<Drawn>;
  /**
   * Not timed: from `top`, the page scrolled down one viewport at a time until the list draws row
   * `row` (its `li[data-at]` of row - 1), that row then scrolled to the top of the page, then quiet.
   * The same steps each time, for both builds: today's list pages rows in as its sentinel comes
   * near; a windowed one draws a viewport and its overscan, so a step of one viewport never passes
   * a row undrawn. A throw when the page stops moving before the row is drawn. How many rows the
   * list then draws.
   */
  deep(row: number): Promise<number>;
  calm(): Promise<void>;
  drawnRows(): DrawnRow[];
}

// deno-lint-ignore no-explicit-any
type Any = any;

export async function installLibraryProbe(place: Place): Promise<string> {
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
  const logic: Any = await import(base + "logic.js");
  const store = core.store;
  const MARKS_PATH = "/api/marks";
  // Paints a `show` may take before the library is called not drawn.
  const MAX_FRAMES = 1000;
  // Scrolls of one viewport a `deep` may take before its row is called never drawn, and in a row
  // that move nothing before the page is called stuck.
  const MAX_DEEP_STEPS = 2000;
  const MAX_STILL_STEPS = 20;
  // How long a mark's catalogue reload may take to come: core.js reloads 2 s after the last Facts event.
  const SETTLE_MS = 5000;
  const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));
  const nextPaint = () => new Promise<void>((r) => gate.afterPaint(r));
  const rowsBox = () => document.querySelector(place.rows) as Element | null;
  const firstRow = () => (rowsBox()?.querySelector(place.row) ?? null) as HTMLElement | null;
  const watched = (): Watch => ({
    box: document.querySelector(place.region),
    region: place.region,
    missing: "no library to watch: " + place.region + " is not on the page",
    drew: () => !!firstRow(),
  });
  const sample = (start: () => void) => gate.sample(watched, start);
  let reloads = 0;
  core.on("tracks", () => reloads++);
  // The events core.js reloads the catalogue for (handleServerEvent): a Facts event that logic.js
  // ownedLogEvent, the page's own, calls the owned log's. Only what every measured build exports.
  const ownedFacts = (ev: Heard): boolean => ev.type.startsWith("Facts") && logic.ownedLogEvent(ev);
  // What the page had heard and loaded when the last mark was sent.
  let atMark = { facts: 0, reloads: 0 };

  const probe: LibraryProbe = {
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
    async show() {
      if (location.hash !== place.route) {
        const changed = new Promise<void>((r) => window.addEventListener("hashchange", () => r(), { once: true }));
        location.hash = place.route;
        await changed;
      }
      for (let i = 0; i < MAX_FRAMES && !firstRow(); i++) await nextPaint();
      if (!firstRow()) throw new Error("the library drew no track row (" + place.rows + " " + place.row + ") at " + place.route);
    },
    firstDraw() {
      history.replaceState(null, "", place.route);
      return sample(() => router.renderRoute());
    },
    noChange: () => sample(() => core.emit("player")),
    async mark(hash, mark, on, timed) {
      const t = store.tracks.get(hash);
      if (!t) throw new Error("the page's catalogue has no track " + hash + " to mark");
      const call = () => (on ? core.actions.mark(hash, t.title || hash, mark) : core.actions.unmark(hash, t.title || hash, mark));
      const marks = () => core.marksOf(hash).slice();
      atMark = { facts: gate.heard(ownedFacts), reloads };
      if (!timed) return { ok: await call(), marks: marks(), ms: null, changed: null, framed: null };
      const before = gate.sent(MARKS_PATH);
      const outcome = gate.arm(MARKS_PATH, watched, "the mark");
      const ok = await call();
      if (gate.sent(MARKS_PATH) === before) {
        gate.disarm();
        throw new Error("the mark sent no POST " + MARKS_PATH);
      }
      const o = await outcome;
      gate.disarm();
      if ("error" in o) throw new Error(o.error);
      return { ok: ok && o.took, marks: marks(), ms: o.drawn.ms, changed: o.drawn.changed, framed: o.drawn.framed };
    },
    async settle(hash, on) {
      // Quiet first: a Facts event the timed sample held back has been handed over by then.
      await gate.calm();
      const row = rowsBox()?.querySelector('.trow[data-mid="' + hash + '"]') ?? null;
      const heart = row?.querySelector(place.heart) ?? null;
      const painted = !!heart && heart.classList.contains("on") === on;
      const facts = () => gate.heard(ownedFacts) - atMark.facts;
      const t0 = performance.now();
      while (facts() > 0 && reloads === atMark.reloads && performance.now() - t0 < SETTLE_MS) await sleep(100);
      await gate.calm();
      return { painted, facts: facts(), reloaded: reloads > atMark.reloads };
    },
    sortNow: () => ({ by: store.sort.by, dir: store.sort.dir }),
    async setSort(s) {
      narrow.setSort(s.by, s.dir);
      await gate.calm();
    },
    sort: () =>
      sample(() => {
        const b = document.querySelector(place.sort) as HTMLElement | null;
        if (!b) throw new Error("no " + place.sort + " on the page to click");
        b.click();
      }),
    async top() {
      window.scrollTo(0, 0);
      history.replaceState(null, "", place.route);
      router.renderRoute();
      await gate.calm();
      const row = firstRow();
      if (!row) throw new Error("the library draws no row to focus");
      row.focus({ preventScroll: true });
      await gate.calm();
    },
    async scroll() {
      const y = window.scrollY;
      const d = await sample(() => window.scrollBy(0, window.innerHeight));
      if (window.scrollY === y) throw new Error("the scroll moved nothing: the page stayed at " + y + " px");
      return d;
    },
    end() {
      const a = document.activeElement as HTMLElement | null;
      if (!a || !a.closest(".trow")) return Promise.reject(new Error("no focused row for End"));
      return sample(() => a.dispatchEvent(new KeyboardEvent("keydown", { key: "End", code: "End", bubbles: true, cancelable: true })));
    },
    async deep(row) {
      await probe.top();
      const at = () => rowsBox()?.querySelector('li[data-at="' + (row - 1) + '"]') as HTMLElement | null;
      // Steps in a row that left the page where it was: today's list at its end until its next page lands.
      let still = 0;
      for (let i = 0; i < MAX_DEEP_STEPS && !at(); i++) {
        const y = window.scrollY;
        window.scrollBy(0, window.innerHeight);
        await nextPaint();
        await nextPaint();
        still = window.scrollY === y ? still + 1 : 0;
        if (still >= MAX_STILL_STEPS && !at()) {
          throw new Error("the page stopped scrolling at " + y + " px before the library drew row " + row + ": " + MAX_STILL_STEPS + " scrolls moved nothing");
        }
      }
      const li = at();
      if (!li) throw new Error("the library drew no row " + row + " after " + MAX_DEEP_STEPS + " scrolls of one viewport");
      li.scrollIntoView({ block: "start" });
      await gate.calm();
      return rowsBox()?.querySelectorAll(place.row).length ?? 0;
    },
    calm: () => gate.calm(),
    drawnRows() {
      const box = rowsBox();
      if (!box) throw new Error("no library rows to read: " + place.rows + " is not on the page");
      return [...box.querySelectorAll<HTMLElement>(place.row)].map((row) => ({
        at: Number((row.closest("li[data-at]") as HTMLElement).dataset.at),
        hash: row.dataset.mid as string,
      }));
    },
  };
  w.__library = probe;
  return asset;
}

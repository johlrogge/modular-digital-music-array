/// <reference lib="deno.ns" />
// The library grids' probe (measure/gridsProbe.ts) on today's Albums tab: library.ts's route drawn by
// core.js's router, with narrow.js's bar and the grid's root of listViews.ts cards, on an in-memory page
// (fakeBrowser.ts, its MutationObserver told of every change as a browser's is) behind a faked node,
// the gate and the probe installed as the harness installs them. Time moves only by frames
// (measureFrames.ts), with timeouts that run once their time has come, so the bar's 120 ms debounce
// is 12 frames. The cards are found by the plan's one selector, as on a node.
import { Browser, install } from "./fakeBrowser.ts";
import { assertEquals, fakeNode } from "./fakeNode.ts";
import { FRAME_MS, pageTime } from "./measureFrames.ts";
import { FakeElement } from "./ui/dom.ts";
import { installGate } from "../measure/gate.ts";
import { type GridsProbe, installGridsProbe } from "../measure/gridsProbe.ts";
import { CHANGED_ARTIST, changedCatalogue, PLACE } from "../measure/gridsPlan.ts";
import { syntheticCatalogue } from "../measure/libraryPlan.ts";

// deno-lint-ignore no-explicit-any
type Any = any;
const g = globalThis as Any;

const doc = new Browser();
install(doc, { mutations: "recorded" });
const time = pageTime(doc, { timers: true });
doc.viewport.resize(800);
const { until } = time;
g.ResizeObserver = class {
  observe() {}
  disconnect() {}
};
// An event the probe dispatches (the bar's `input`) reaches the page's listeners, as a browser's does.
(FakeElement.prototype as Any).dispatchEvent = function (this: FakeElement, e: Event) {
  doc.dispatch(this, e.type, e);
  return true;
};

const view = doc.el("section", { id: "view" });
doc.body.append(view, doc.el("div", { id: "overlays" }), doc.el("div", { id: "toast" }, doc.el("span", { id: "toast-msg" }), doc.el("button", { id: "toast-act" })));
// As app.js: narrow.js's filter sheet is given the fields it wires.
for (const id of ["f-emin", "f-emax", "f-bc", "f-bt", "f-jump", "f-scrim", "f-reset", "f-apply"]) doc.body.append(doc.el("input", { id }));
doc.body.append(doc.el("button", { "data-close-filters": "" }), doc.el("div", { id: "fsheet" }));
const app = doc.el("script", { type: "module" });
app.src = import.meta.resolve("../static/js/app.js");
const pageQuery = doc.querySelector.bind(doc);
doc.querySelector = (selector: string) => (selector.startsWith("script") ? app : pageQuery(selector));
let hash = PLACE.route;
g.location = { get hash() { return hash; }, set hash(h: string) { hash = h; } };
g.history = { replaceState: (_s: unknown, _t: string, h: string) => void (hash = h) };

const core = await import("../static/js/core.js");
const lists = await import("../static/js/lists.js");
const narrow = await import("../static/js/narrow.js");
const views = await import("../static/js/views.js");
const { placeholderTrack } = await import("../static/js/logic.js");
core.init();
narrow.init();
lists.init();
views.init();
const store = core.store as unknown as { nb: Record<string, string>; order: string[] };

/** Three albums over four tracks; the grid sorts them by name: Blue, Green, Red. */
const TRACKS = [
  { h: "sha256:a", album: "Blue", artist: "Ann" },
  { h: "sha256:b", album: "Red", artist: "Bo" },
  { h: "sha256:c", album: "Blue", artist: "Ann" },
  { h: "sha256:d", album: "Green", artist: "Cy" },
].map((t, i) => ({ ...placeholderTrack(t.h), title: "Song " + i, album: t.album, artist: t.artist, added: "2026-12-0" + (i + 1) + "T00:00:00Z", marks: [] as string[] }));

/** The served catalogue's functions, as the harness hands them to the page (gridsProbe.ts catalogue). */
const fromSource = <F>(f: F): F => new Function("return " + String(f))() as F;

/** The gate and the probe on the Albums tab, the node faked; the page's frames and fetch as they were after `fn`. */
async function withProbe(fn: (probe: GridsProbe, node: ReturnType<typeof fakeNode>) => Promise<void>): Promise<void> {
  const node = fakeNode({
    "GET /api/tracks": { status: 200, body: TRACKS },
    "GET /api/library/match?q=Green": { status: 200, body: { tracks: ["sha256:d"] } },
  });
  const kept = { raf: g.requestAnimationFrame, caf: g.cancelAnimationFrame };
  try {
    installGate();
    await core.loadCatalogue();
    hash = PLACE.route;
    core.renderRoute();
    await installGridsProbe(PLACE);
    const probe = g.__grids as GridsProbe;
    assertEquals(await until(probe.catalogue(null, fromSource(syntheticCatalogue), fromSource(changedCatalogue))), 4);
    await until(probe.show());
    await fn(probe, node);
  } finally {
    node.restore();
    Object.assign(g, { requestAnimationFrame: kept.raf, cancelAnimationFrame: kept.caf });
    if (store.nb[narrow.LIBRARY_KEY]) narrow.clearNarrowing(narrow.LIBRARY_KEY);
    doc.activeElement = null;
    time.clear();
  }
}

async function rejects(p: Promise<unknown>): Promise<string> {
  try {
    await p;
  } catch (e) {
    return e instanceof Error ? e.message : String(e);
  }
  throw new Error("expected a rejection");
}

const matchesSent = (node: ReturnType<typeof fakeNode>) => node.sent.filter((s) => s.path.startsWith(PLACE.match)).map((s) => s.path);

Deno.test("the plan's one selector finds the grid's cards: one a.card per album in the grid, its name and artist read", async () => {
  await withProbe(async (probe) => {
    assertEquals(probe.drawnCards(), [{ name: "Blue", meta: "Ann" }, { name: "Green", meta: "Cy" }, { name: "Red", meta: "Bo" }]);
    const found = view.querySelectorAll(PLACE.card);
    // listViews.ts albumCard: a link to the album's page, in the grid root's div.grid, and nothing else is.
    assertEquals(found.map((c) => [c.tag, c.getAttribute("class"), c.parent!.getAttribute("class"), (c.getAttribute("href") ?? "").startsWith("#/album/")]), [
      ["a", "card", "grid", true],
      ["a", "card", "grid", true],
      ["a", "card", "grid", true],
    ]);
  });
});

Deno.test("a first draw switches from the Tracks tab to the Albums tab, sampled to the paint after the cards came", async () => {
  await withProbe(async (probe) => {
    await until(probe.top());
    const d = await until(probe.firstDraw());
    assertEquals([d.drew, d.changed, d.ms >= FRAME_MS, hash], [true, true, true, PLACE.route]);
    assertEquals(probe.drawnCards().length, 3);
  });
});

Deno.test("a catalogue event is the console's own reload, timed from its answer: the changed album's card shows the new artist, and back", async () => {
  await withProbe(async (probe, node) => {
    await until(probe.top());
    const loads = node.sent.filter((s) => s.path === PLACE.tracks).length;
    const on = await until(probe.catalogueEvent("Blue", true));
    assertEquals([on.ok, on.drew, on.changed, on.ms >= 0], [true, true, true, true]);
    assertEquals(probe.drawnCards()[0], { name: "Blue", meta: "Ann" + CHANGED_ARTIST });
    assertEquals(probe.drawnCards().slice(1).map((c) => c.meta), ["Cy", "Bo"]);
    await until(probe.top());
    const off = await until(probe.catalogueEvent("Blue", false));
    assertEquals([off.ok, off.changed], [true, true]);
    assertEquals(probe.drawnCards()[0], { name: "Blue", meta: "Ann" });
    assertEquals([node.sent.filter((s) => s.path === PLACE.tracks).length - loads, store.order.length], [2, 4]);
  });
});

Deno.test("a catalogue event for an album the catalogue lacks fails loudly, naming it", async () => {
  await withProbe(async (probe) => {
    await until(probe.top());
    const why = await rejects(until(probe.catalogueEvent("Purple", true)));
    assertEquals(why.includes("no track of the album Purple"), true);
  });
});

Deno.test("a narrowing types a word in the bar and is timed from the node's answer: the grid narrows to that album; each sample asks again", async () => {
  await withProbe(async (probe, node) => {
    for (let i = 0; i < 2; i++) {
      await until(probe.top());
      assertEquals(probe.drawnCards().length, 3);
      const n = await until(probe.narrowing("Green"));
      assertEquals([n.ok, n.drew, n.changed], [true, true, true]);
      assertEquals(probe.drawnCards(), [{ name: "Green", meta: "Cy" }]);
    }
    // Never a kept answer: the probe forgets them before each sample.
    assertEquals(matchesSent(node), [PLACE.match + "?q=Green", PLACE.match + "?q=Green"]);
    // top empties the bar again.
    await until(probe.top());
    assertEquals([probe.drawnCards().length, (view.querySelector(PLACE.input) as Any).value, store.nb[narrow.LIBRARY_KEY]], [3, "", ""]);
  });
});

Deno.test("a narrowing refuses a bar that already holds text, and one whose request gets no answer fails loudly", async () => {
  await withProbe(async (probe) => {
    await until(probe.top());
    await until(probe.narrowing("Green"));
    assertEquals(await rejects(until(probe.narrowing("Green"))), 'the bar already holds "Green": a narrowing starts from an empty bar');
    await until(probe.top());
    // The fake node has no answer for this word: offline.
    const why = await rejects(until(probe.narrowing("Nothing")));
    assertEquals(why.startsWith("the narrowing got no answer"), true);
  });
});

Deno.test("the grid on utsikt draws nothing for a player event: no change, no frame of its own, the same cards (the DOM grid rebuilt in 20 of 20)", async () => {
  await withProbe(async (probe) => {
    await until(probe.top());
    const first = view.querySelector(PLACE.card);
    const d = await until(probe.noChange());
    assertEquals([d.drew, d.changed, d.framed, view.querySelector(PLACE.card) === first], [true, false, false, true]);
  });
});

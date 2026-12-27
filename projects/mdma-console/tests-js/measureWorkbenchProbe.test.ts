/// <reference lib="deno.ns" />
// The workbench measurement's probe (measure/workbenchProbe.ts) in the console's own page: today's
// workbench (workbench.js, its two trackList.js narrowedTracks panes of lists.js rows) on an in-memory
// page (fakeBrowser.ts, its MutationObserver told of every change as a browser's is) behind a faked
// node, the gate and the probe installed as the harness installs them. Time moves only by frames
// (measureFrames.ts).
//
// The playlist is the harness's: the gate answers its GET itself (gate.ts serveGet), so the node is
// never asked for it, and nothing is sent to the node but reads. The rows are found by the plan's
// selectors (workbenchPlan.ts PLACE), which these tests hold against today's markup.
import { Browser, type El, install } from "./fakeBrowser.ts";
import { assertEquals, fakeNode } from "./fakeNode.ts";
import { pageTime } from "./measureFrames.ts";
import { installGate } from "../measure/gate.ts";
import { installWorkbenchProbe, type WorkbenchProbe } from "../measure/workbenchProbe.ts";
import { PLACE, servedPlaylist } from "../measure/workbenchPlan.ts";
import { syntheticCatalogue } from "../measure/libraryPlan.ts";

// deno-lint-ignore no-explicit-any
type Any = any;
const g = globalThis as Any;

const doc = new Browser();
install(doc, { mutations: "recorded" });
const time = pageTime(doc, { timers: true });
const { until } = time;
g.ResizeObserver = class {
  observe() {}
  disconnect() {}
};
// The page's keys: what a browser's KeyboardEvent carries for a key with no modifier.
g.KeyboardEvent = class {
  shiftKey = false;
  ctrlKey = false;
  altKey = false;
  metaKey = false;
  constructor(public type: string, init: Record<string, unknown>) {
    Object.assign(this, init);
  }
};
// workbench.js finds its playlist rows as `ul.trows > li[data-at]`; the fake page knows no child
// combinator, and there every such <li> is a child of its list, so a descendant one finds the same.
for (const proto of [Object.getPrototypeOf(doc), Object.getPrototypeOf(doc.body)]) {
  const all = proto.querySelectorAll;
  proto.querySelectorAll = function (this: unknown, selector: string) {
    return all.call(this, selector.replace(/\s*>\s*/g, " "));
  };
}

const view = doc.el("section", { id: "view" });
doc.body.append(view, doc.el("div", { id: "overlays" }), doc.el("div", { id: "toast" }, doc.el("span", { id: "toast-msg" }), doc.el("button", { id: "toast-act" })));
const app = doc.el("script", { type: "module" });
app.src = import.meta.resolve("../static/js/app.js");
const pageQuery = doc.querySelector.bind(doc);
doc.querySelector = (selector: string) => (selector.startsWith("script") ? app : pageQuery(selector));
// A link: the hash set, the router drawing it (as app.js does on hashchange), then the page's hashchange listeners.
let hash = "#/settings";
const onHash: (() => void)[] = [];
g.window.addEventListener = (type: string, fn: () => void) => void (type === "hashchange" && onHash.push(fn));
g.location = {
  get hash() {
    return hash;
  },
  set hash(h: string) {
    hash = h;
    core.renderRoute();
    for (const fn of onHash.splice(0)) fn();
  },
};
g.history = { replaceState: (_s: unknown, _t: string, h: string) => void (hash = h) };

const core = await import("../static/js/core.js");
const lists = await import("../static/js/lists.js");
const workbench = await import("../static/js/workbench.js");
const { placeholderTrack } = await import("../static/js/logic.js");
lists.init();
workbench.init();
core.route("settings", (root: El) => root.append(doc.el("h1")));

const HASHES = ["sha256:a", "sha256:b", "sha256:c", "sha256:d"];
const TRACKS = HASHES.map((h, i) => ({ ...placeholderTrack(h), title: "Song " + h.slice(-1), artist: "Artist", added: "2026-12-0" + (i + 1) + "T00:00:00Z", marks: [] as string[] }));

/** The gate and the probe on the console's page, the node faked, the playlist of `lines` served; the page's frames and fetch as they were after `fn`. */
async function withProbe(lines: number, fn: (probe: WorkbenchProbe, node: ReturnType<typeof fakeNode>) => Promise<void>): Promise<void> {
  const node = fakeNode({ "GET /api/tracks": { status: 200, body: TRACKS } });
  const kept = { raf: g.requestAnimationFrame, caf: g.cancelAnimationFrame };
  try {
    installGate();
    await core.loadCatalogue();
    hash = "#/settings";
    core.renderRoute();
    await installWorkbenchProbe(PLACE);
    const probe = g.__workbench as WorkbenchProbe;
    probe.playlist(servedPlaylist(HASHES, lines));
    await until(probe.show());
    await fn(probe, node);
  } finally {
    node.restore();
    Object.assign(g, { requestAnimationFrame: kept.raf, cancelAnimationFrame: kept.caf });
    doc.activeElement = null;
    time.clear();
  }
}

/** The row of line or index `at` in `pane`. */
const rowAt = (pane: "lib" | "pl", at: number) => view.querySelector(PLACE.rows[pane] + ' li[data-at="' + at + '"] .trow')!;

async function rejects(p: Promise<unknown>): Promise<string> {
  try {
    await p;
  } catch (e) {
    return e instanceof Error ? e.message : String(e);
  }
  throw new Error("expected a rejection");
}

Deno.test("the plan's row selectors find today's workbench rows: the library in its sort, the served playlist in file order, and nothing of the pane tabs", async () => {
  await withProbe(6, async (probe) => {
    assertEquals(probe.drawnRows("lib"), [...HASHES].reverse().map((hash, at) => ({ at, hash })));
    assertEquals(probe.drawnRows("pl"), servedPlaylist(HASHES, 6).entries.map((e, at) => ({ at, hash: e.hash })));
    // Each pane's whole selector, its box and its row, reads the same rows from the page.
    assertEquals([view.querySelectorAll(PLACE.rows.lib + " " + PLACE.row).length, view.querySelectorAll(PLACE.rows.pl + " " + PLACE.row).length], [4, 6]);
    // The playlist pane's heading says the playlist's length.
    assertEquals(probe.lines(), 6);
    // The bar's pane tabs carry data-pane too: buttons, holding no list.
    assertEquals(view.querySelectorAll('[data-pane="pl"]').map((e: El) => e.tagName.toLowerCase()).sort(), ["button", "section"]);
  });
});

Deno.test("the served playlist never reaches the node: every request the page sent it is a read, none of them the playlist", async () => {
  await withProbe(6, async (probe, node) => {
    await until(probe.firstDraw());
    await until(probe.top("pl"));
    dispatching();
    await until(probe.step());
    assertEquals(node.sent.filter((s) => s.method !== "GET" || s.path.startsWith("/api/playlists")), []);
    // The page did ask for it, each draw: the gate answered.
    assertEquals((g.__gate.sent(PLACE.playlist) as number) >= 3, true);
  });
});

Deno.test("a first draw mounts the workbench anew, the served playlist's load in its time, and ends with a row in each pane", async () => {
  await withProbe(6, async (probe) => {
    const list = view.querySelector(PLACE.rows.pl);
    const d = await until(probe.firstDraw());
    assertEquals([d.drew, d.changed, view.querySelector(PLACE.rows.pl) !== list, probe.drawnRows("pl").length], [true, true, true, 6]);
  });
});

Deno.test("a player event redraws today's panes", async () => {
  await withProbe(6, async (probe) => {
    const d = await until(probe.noChange());
    assertEquals([d.drew, d.changed], [true, true]);
  });
});

Deno.test("top mounts the workbench anew at the top of the page, the focus on the first row of the pane asked for", async () => {
  await withProbe(6, async (probe) => {
    const w = g.window;
    const kept = w.scrollTo;
    w.scrollTo = (_x: number, y: number) => void (w.scrollY = y);
    try {
      const list = view.querySelector(PLACE.rows.lib);
      w.scrollY = 5000;
      await until(probe.top("lib"));
      assertEquals([view.querySelector(PLACE.rows.lib) !== list, w.scrollY, doc.activeElement === rowAt("lib", 0)], [true, 0, true]);
      await until(probe.top("pl"));
      assertEquals(doc.activeElement === rowAt("pl", 0), true);
    } finally {
      w.scrollTo = kept;
      w.scrollY = 0;
    }
  });
});

/** Let the focused row's dispatchEvent reach the page's listeners, as a browser's does. */
function dispatching(): void {
  const row = doc.activeElement as Any;
  row.dispatchEvent = (e: { type: string }) => doc.dispatch(row, e.type, e);
}

Deno.test("a cursor step is ArrowDown on the focused playlist line: the focus moves to the next line and the insertion marker after it, in the sample", async () => {
  await withProbe(6, async (probe) => {
    await until(probe.top("pl"));
    dispatching();
    const d = await until(probe.step());
    // The cursor is the gap after the selected line: its marker sits before the line after it (cursorLogic.js markerFor).
    const li = rowAt("pl", 2).parent as El;
    assertEquals([doc.activeElement === rowAt("pl", 1), li.classList.contains("ins-before"), d.drew, d.changed], [true, true, true, true]);
  });
});

Deno.test("a cursor step that leaves the focus where it was fails loudly, and one with no playlist row focused says so", async () => {
  await withProbe(6, async (probe) => {
    await until(probe.top("pl"));
    // The last line: Down has nowhere to go.
    (rowAt("pl", 5) as Any).focus();
    dispatching();
    assertEquals(await rejects(until(probe.step())), "the cursor step moved nothing: the focus stayed on playlist line 5");
    await until(probe.top("lib"));
    assertEquals(await rejects(probe.step()), "no focused playlist row for the cursor step");
  });
});

Deno.test("End on the focused library row moves the focus to its last row, in the sample; with no library row focused it says so", async () => {
  await withProbe(6, async (probe) => {
    await until(probe.top("lib"));
    dispatching();
    const d = await until(probe.end());
    assertEquals([doc.activeElement === rowAt("lib", 3), d.drew, d.changed], [true, true, true]);
    await until(probe.top("pl"));
    assertEquals(await rejects(probe.end()), "no focused library row for End");
  });
});

Deno.test("a scroll sample moves the page one viewport, and fails loudly when it moved nothing", async () => {
  await withProbe(6, async (probe) => {
    const w = g.window;
    const kept = w.scrollBy;
    w.scrollBy = (_x: number, dy: number) => void (w.scrollY += dy);
    try {
      const d = await until(probe.scroll());
      // Today's lists draw nothing on a scroll that brings no page in: judged against the budget alone (PLAN.budgetOnly).
      assertEquals([w.scrollY, d.drew], [w.innerHeight, true]);
    } finally {
      w.scrollBy = kept;
      w.scrollY = 0;
    }
    assertEquals(await rejects(until(probe.scroll())), "the scroll moved nothing: the page stayed at 0 px");
  });
});

Deno.test("a served catalogue is what the library pane draws, and the served playlist's lines keep the node's tracks", async () => {
  await withProbe(6, async (probe) => {
    assertEquals(await until(probe.catalogue(8, syntheticCatalogue)), 8);
    await until(probe.top("lib"));
    assertEquals([probe.drawnRows("lib").length, probe.drawnRows("pl").map((r) => r.hash)], [8, servedPlaylist(HASHES, 6).entries.map((e) => e.hash)]);
  });
});

Deno.test("without a served playlist the workbench draws no playlist row, and show says which pane", async () => {
  await withProbe(6, async (probe, node) => {
    probe.playlist(null);
    node.answers["GET " + PLACE.playlist] = { status: 404, body: { error: "no such playlist" } };
    hash = "#/settings";
    core.renderRoute();
    assertEquals(await rejects(until(probe.show(), 1100)), "the workbench drew no row in " + PLACE.rows.lib + " " + PLACE.row + " or " + PLACE.rows.pl + " " + PLACE.row + " at " + PLACE.route);
    // And no line count: a pane with no heading count is never read as some length.
    assertEquals(await rejects((async () => probe.lines())()), "no line count in " + PLACE.count + ": \"\"");
  });
});

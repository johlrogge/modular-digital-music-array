/// <reference lib="deno.ns" />
// The library measurement's probe (measure/libraryProbe.ts) in the console's own page: core.js and
// rowPane.ts's real pane (a root of trackListView.ts, windowed) on an in-memory page (fakeBrowser.ts, its
// MutationObserver told of every change as a browser's is) behind a faked node, the gate and the
// probe installed as the harness installs them. The library route here stands in for library.ts
// viewLibrary's Tracks tab: rowPane.ts's pane of the sorted catalogue under a bar that answers all,
// asked again on "tracks" and "sort", as narrowedView is. Time moves only by frames (measureFrames.ts), with
// timeouts that run once their time has come, so a settle's 5 s is 500 frames.
//
// The page's event stream is the console's own (core.js startSync) over a stream the test speaks
// for, as the gate wraps it. On a node it carries no Facts event after a mark today (the console's
// bridge dials playback's events.sock; ACID's events are relayed on the gateway's): the fake node
// sends none unless a test says one, and then as the console relays it, an owned log's without `log`.
//
// A mark is the console's own actions.mark over POST /api/marks, timed from its answer, which the
// page applies in place (the row's heart); settle reads that heart and waits for a reload only when a
// Facts event came; End is a keydown on the focused row that lands the focus on the last row; a sort
// sample is the title button's click; the drawn rows are read from the list.
import { Browser, type El, install } from "./fakeBrowser.ts";
import { assertEquals, fakeNode } from "./fakeNode.ts";
import { FRAME_MS, pageTime } from "./measureFrames.ts";
import { installGate } from "../measure/gate.ts";
import { installLibraryProbe, type LibraryProbe } from "../measure/libraryProbe.ts";
import { PLACE, syntheticCatalogue } from "../measure/libraryPlan.ts";

// deno-lint-ignore no-explicit-any
type Any = any;
const g = globalThis as Any;

const doc = new Browser();
install(doc, { mutations: "recorded" });
const time = pageTime(doc, { timers: true });
// The window shows 800 px of the page: the pane, windowed, draws the rows it shows.
doc.viewport.resize(800);
const { frame, until } = time;
g.ResizeObserver = class {
  observe() {}
  disconnect() {}
};
// The page's End: what a browser's KeyboardEvent carries for a key with no modifier.
g.KeyboardEvent = class {
  shiftKey = false;
  ctrlKey = false;
  altKey = false;
  metaKey = false;
  constructor(public type: string, init: Record<string, unknown>) {
    Object.assign(this, init);
  }
};

const view = doc.el("section", { id: "view" });
doc.body.append(view, doc.el("div", { id: "overlays" }), doc.el("div", { id: "toast" }, doc.el("span", { id: "toast-msg" }), doc.el("button", { id: "toast-act" })));
const app = doc.el("script", { type: "module" });
app.src = import.meta.resolve("../static/js/app.js");
const pageQuery = doc.querySelector.bind(doc);
doc.querySelector = (selector: string) => (selector.startsWith("script") ? app : pageQuery(selector));
let hash = PLACE.route;
g.location = { get hash() { return hash; }, set hash(h: string) { hash = h; } };
g.history = { replaceState: (_s: unknown, _t: string, h: string) => void (hash = h) };

const core = await import("../static/js/core.js");
const router = await import("../static/js/router.js");
const lists = await import("../static/js/lists.js");
const { rowPane } = await import("../static/js/rowPane.ts");
const { LIBRARY_KIND, NO_MATCHES_NOTE, NO_MUSIC_NOTE } = await import("../static/js/libraryTracks.ts");
const { placeholderTrack } = await import("../static/js/logic.js");

const HASHES = ["sha256:a", "sha256:b", "sha256:c", "sha256:d"];
const TRACKS = HASHES.map((h, i) => ({ ...placeholderTrack(h), title: "Song " + h.slice(-1), artist: "Artist", added: "2026-12-0" + (i + 1) + "T00:00:00Z", marks: [] as string[] }));

lists.init();
/**
 * A windowed list's stand-in (utsikt's, static/js/ui/windowed.ts): `rows` rows of ROW_PX each, the
 * page scrolling, and only the rows of the viewport and OVERSCAN_PX around it drawn, again on every
 * scroll. Null: the library's pane, as library.ts draws it.
 */
let windowedRows: number | null = null;
const ROW_PX = 50;
const OVERSCAN_PX = 200;
let drawWindow = () => {};

router.route("library/:tab?", (root: El) => {
  const box = doc.el("div");
  root.append(box);
  if (windowedRows !== null) {
    const n = windowedRows;
    const ul = doc.el("ul", { class: "trows" });
    box.append(ul);
    drawWindow = () => {
      const y = g.window.scrollY as number;
      const first = Math.max(0, Math.floor((y - OVERSCAN_PX) / ROW_PX));
      const last = Math.min(n, Math.ceil((y + g.window.innerHeight + OVERSCAN_PX) / ROW_PX));
      ul.replaceChildren(...Array.from({ length: last - first }, (_, k) => doc.el("li", { "data-at": String(first + k) }, doc.el("div", { class: "trow", "data-mid": "sha256:w" + (first + k), tabindex: "0" }))));
    };
    drawWindow();
    return;
  }
  // The bar stands in for narrow.js's: no words and no filters, so its answer is all, given again when the
  // catalogue or the sort is new, as narrowedView's is. The pane hears the player and the marks itself.
  const bar = { el: doc.el("div") as unknown as HTMLElement, refresh: (): void => pane.answer({ kind: "all" }, { text: "", f: {}, nFilters: 0, narrowed: false }) };
  const pane = rowPane({ kind: LIBRARY_KIND, rows: { order: "sorted" }, empty: { missing: () => NO_MUSIC_NOTE, none: NO_MATCHES_NOTE } }, () => bar);
  box.append(pane.el as unknown as El);
  bar.refresh();
  router.onView("sort", () => bar.refresh());
  return () => pane.dispose();
});

/** A server event stream the test speaks for: `say(event)` sends one, as the console's /player/events does. */
class FakeEventSource {
  static last: FakeEventSource | null = null;
  readyState = 1;
  #listeners: { type: string; fn: (e: unknown) => void }[] = [];
  constructor(_url: string) {
    FakeEventSource.last = this;
  }
  addEventListener(type: string, fn: (e: unknown) => void) {
    this.#listeners.push({ type, fn });
  }
  say(data: unknown) {
    for (const l of this.#listeners) if (l.type === "message") l.fn({ data: JSON.stringify(data) });
  }
  close() {}
}

/** A Facts event of the owned log as the console relays it (main.rs relay_json: no `log`), or of `log`. */
const facts = (log?: string) => ({ type: "FactsAsserted", ...(log ? { log } : {}), entity: "sha256:c", count: 1, cursor: "line:9" });

/** The node's catalogue as GET /api/tracks answers it, with the marks POST /api/marks changed. */
const marks = new Map(HASHES.map((h) => [h, [] as string[]]));
const tracks = () => TRACKS.map((t) => ({ ...t, marks: marks.get(t.hash)!.slice() }));
/** Whether GET /api/tracks fails: a reload that never lands. */
let tracksDown = false;

/** The gate and the probe on the library's page, the node faked; the page's frames and fetch as they were after `fn`. */
async function withProbe(fn: (probe: LibraryProbe, node: ReturnType<typeof fakeNode>) => Promise<void>): Promise<void> {
  for (const h of HASHES) marks.set(h, []);
  tracksDown = false;
  const node = fakeNode({});
  Object.defineProperty(node.answers, "GET /api/tracks", { get: () => (tracksDown ? { status: 500, body: { error: "down" } } : { status: 200, body: tracks() }) });
  Object.defineProperty(node.answers, "POST /api/marks", {
    get: () => {
      const body = node.sent[node.sent.length - 1].body as { action: string; hashes: string[]; mark: string };
      const [h] = body.hashes;
      const was = marks.get(h)!;
      const now = body.action === "mark" ? [...new Set([...was, body.mark])] : was.filter((m) => m !== body.mark);
      marks.set(h, now);
      return { status: 200, body: { changed: now.length === was.length ? [] : [h], tracks: tracks().filter((t) => t.hash === h) } };
    },
  });
  const kept = { raf: g.requestAnimationFrame, caf: g.cancelAnimationFrame, es: g.EventSource };
  g.EventSource = FakeEventSource;
  try {
    installGate();
    core.startSync();
    await core.loadCatalogue();
    hash = PLACE.route;
    router.renderRoute();
    await installLibraryProbe(PLACE);
    const probe = g.__library as LibraryProbe;
    await until(probe.show());
    await fn(probe, node);
  } finally {
    node.restore();
    Object.assign(g, { requestAnimationFrame: kept.raf, cancelAnimationFrame: kept.caf, EventSource: kept.es });
    doc.activeElement = null;
    time.clear();
  }
}

/** The row of `hash` in the library's list. */
const rowOf = (hash: string) => view.querySelector('.trow[data-mid="' + hash + '"]')!;

async function rejects(p: Promise<unknown>): Promise<string> {
  try {
    await p;
  } catch (e) {
    return e instanceof Error ? e.message : String(e);
  }
  throw new Error("expected a rejection");
}

Deno.test("the drawn rows are the library list's, by index and track, in the page's sort (added, newest first)", async () => {
  await withProbe(async (probe) => {
    assertEquals(probe.drawnRows(), [...HASHES].reverse().map((hash, at) => ({ at, hash })));
  });
});

Deno.test("a mark goes through the console's own action to POST /api/marks, timed from its answer until the row repainted", async () => {
  await withProbe(async (probe, node) => {
    const a = await until(probe.mark("sha256:c", "liked", true, true));
    assertEquals(node.posts().map((p) => p.body), [{ action: "mark", hashes: ["sha256:c"], mark: "liked" }]);
    assertEquals([a.ok, a.marks, a.changed, a.framed !== null, a.ms !== null && a.ms >= FRAME_MS], [true, ["liked"], true, true, true]);
    // The row says so: its heart is drawn again in place (the root fed the marks), the change the sample watched.
    assertEquals(rowOf("sha256:c").querySelector('[aria-pressed="true"]') !== null, true);
    const b = await until(probe.mark("sha256:c", "liked", false, true));
    assertEquals([b.ok, b.marks, b.changed], [true, [], true]);
    assertEquals(node.posts().map((p) => (p.body as { action: string }).action), ["mark", "unmark"]);
  });
});

Deno.test("while a mark is timed, every other answer waits until its sample ended; its own goes through", async () => {
  await withProbe(async (probe) => {
    const marking = probe.mark("sha256:b", "liked", true, true);
    let player = false;
    fetch("/api/player").then(() => (player = true), () => (player = true));
    await frame();
    assertEquals(player, false);
    await until(marking);
    await frame();
    assertEquals(player, true);
  });
});

Deno.test("an untimed mark is the same call, with no sample", async () => {
  await withProbe(async (probe, node) => {
    const a = await until(probe.mark("sha256:a", "liked", true, false));
    assertEquals([a.ok, a.marks, a.ms, a.changed], [true, ["liked"], null, null]);
    assertEquals(node.posts().length, 1);
  });
});

/** How many GET /api/tracks the page sent: a catalogue reload. */
const reloadsSent = (node: ReturnType<typeof fakeNode>) => node.sent.filter((r) => r.method === "GET" && r.path === "/api/tracks").length;

Deno.test("a mark's answer is applied in place: the heart repainted, the catalogue not loaded again, and settle says so without a wait", async () => {
  await withProbe(async (probe, node) => {
    const loads = reloadsSent(node);
    await until(probe.mark("sha256:c", "liked", true, true));
    const t0 = time.now();
    assertEquals(await until(probe.settle("sha256:c", true)), { painted: true, facts: 0, reloaded: false });
    assertEquals(time.now() - t0 < 1000, true);
    await until(probe.mark("sha256:c", "liked", false, true));
    assertEquals(await until(probe.settle("sha256:c", false)), { painted: true, facts: 0, reloaded: false });
    // Long after: still no reload, as on a node today.
    for (let i = 0; i < 300; i++) await frame();
    assertEquals(reloadsSent(node), loads);
  });
});

Deno.test("settle says when the row's heart does not show the mark asked", async () => {
  await withProbe(async (probe) => {
    await until(probe.mark("sha256:c", "liked", true, true));
    assertEquals((await until(probe.settle("sha256:c", false))).painted, false);
    // A track the list does not draw has no heart to show it.
    assertEquals((await until(probe.settle("sha256:none", true))).painted, false);
  });
});

Deno.test("a Facts event of the owned log, held while the mark was timed, makes the page reload 2 s later; settle waits for it", async () => {
  await withProbe(async (probe, node) => {
    const loads = reloadsSent(node);
    const marking = probe.mark("sha256:c", "liked", true, true);
    await frame();
    FakeEventSource.last!.say(facts());
    await until(marking);
    const t0 = time.now();
    assertEquals(await until(probe.settle("sha256:c", true), 400), { painted: true, facts: 1, reloaded: true });
    assertEquals(time.now() - t0 >= 2000, true);
    assertEquals(reloadsSent(node), loads + 1);
  });
});

Deno.test("another log's Facts event, or one whose log is null, reloads nothing, and settle does not wait for it", async () => {
  await withProbe(async (probe, node) => {
    const loads = reloadsSent(node);
    await until(probe.mark("sha256:c", "liked", true, true));
    FakeEventSource.last!.say(facts("recordings"));
    // Handed on as it came: a null `log` is no owned log to core.js, so none to settle either.
    FakeEventSource.last!.say({ ...facts(), log: null });
    for (let i = 0; i < 300; i++) await frame();
    assertEquals(reloadsSent(node), loads);
    assertEquals(await until(probe.settle("sha256:c", true)), { painted: true, facts: 0, reloaded: false });
  });
});

Deno.test("a Facts event whose reload never lands is said after 5 s", async () => {
  await withProbe(async (probe) => {
    await until(probe.mark("sha256:c", "liked", true, true));
    tracksDown = true;
    FakeEventSource.last!.say(facts());
    const t0 = time.now();
    assertEquals(await until(probe.settle("sha256:c", true), 700), { painted: true, facts: 1, reloaded: false });
    assertEquals(time.now() - t0 >= 5000, true);
  });
});

/** What the region draws, without the values that name a track: every element's tag, classes and attribute names, in order. */
function shape(e: El): string[] {
  const own = e.tagName + "." + (e.getAttribute("class") ?? "") + "[" + [...(e as Any).attributes.keys()].sort().join(",") + "]";
  return [own, ...(e.children as Any[]).filter((c) => typeof c.tagName === "string").flatMap((c) => shape(c as El))];
}

Deno.test("a made-up catalogue draws what a real one of its length does: the same elements, row for row", async () => {
  await withProbe(async (probe) => {
    // A real catalogue of 8: every track its own, each with a cover; the made-up one copies its first 4 up to 8.
    const real8 = (real: unknown[]) =>
      Array.from({ length: 8 }, (_, i) => ({ ...(real[i % real.length] as object), hash: "sha256:r" + i, title: "Real " + i, album: "Album " + i, cover_url: "/covers/" + i + ".jpg", added: "2026-11-" + String(10 + i) + "T00:00:00Z" }));
    const drawn = async (serve: (real: unknown[], n: number) => unknown[]) => {
      assertEquals(await until(probe.catalogue(8, serve)), 8);
      await until(probe.top());
      const d = await until(probe.firstDraw());
      return { d: [d.drew, d.changed], shape: shape(view), rows: probe.drawnRows().length };
    };
    const real = await drawn((r) => real8(r));
    const made = await drawn((r, n) => syntheticCatalogue(real8(r).slice(0, 4), n));
    assertEquals(made, real);
    assertEquals(real.rows, 8);
  });
});

Deno.test("top mounts the library anew at the top of the page, the focus on its first row", async () => {
  await withProbe(async (probe) => {
    const w = g.window;
    const kept = w.scrollTo;
    w.scrollTo = (_x: number, y: number) => void (w.scrollY = y);
    try {
      const list = view.querySelector(PLACE.rows);
      w.scrollY = 5000;
      await until(probe.top());
      assertEquals([view.querySelector(PLACE.rows) !== list, w.scrollY, doc.activeElement === rowOf("sha256:d")], [true, 0, true]);
    } finally {
      w.scrollTo = kept;
      w.scrollY = 0;
    }
  });
});

Deno.test("deep mounts the list anew at the top, scrolls until it draws the row, brings that row to the top, and says how many rows it draws", async () => {
  await withProbe(async (probe) => {
    const list = view.querySelector(PLACE.rows);
    assertEquals(await until(probe.deep(3)), 4);
    assertEquals(view.querySelector(PLACE.rows) !== list, true);
    assertEquals((view.querySelector('li[data-at="2"]') as Any).scrolls, [{ block: "start" }]);
  });
});

Deno.test("deep fails, naming the row, when the page never moves", async () => {
  await withProbe(async (probe) => {
    assertEquals(await rejects(until(probe.deep(1000), 200)), "the page stopped scrolling at 0 px before the library drew row 1000: 20 scrolls moved nothing");
  });
});

/** The probe over the windowed stand-in of `rows` rows, the page scrolling as a browser's does (to its end at most); the steps it was scrolled by. */
async function withWindowed(rows: number, fn: (probe: LibraryProbe, steps: number[]) => Promise<void>): Promise<void> {
  const w = g.window;
  const kept = { scrollBy: w.scrollBy, scrollTo: w.scrollTo };
  const steps: number[] = [];
  const to = (y: number) => {
    w.scrollY = Math.max(0, Math.min(rows * ROW_PX - w.innerHeight, y));
    drawWindow();
  };
  windowedRows = rows;
  w.scrollTo = (_x: number, y: number) => to(y);
  w.scrollBy = (_x: number, dy: number) => (steps.push(dy), to(w.scrollY + dy));
  try {
    await withProbe((probe) => fn(probe, steps));
  } finally {
    windowedRows = null;
    Object.assign(w, kept, { scrollY: 0 });
  }
}

Deno.test("deep reaches row 1,000 of a windowed list of 10,000 that draws only the rows near the scroll position: one viewport a step, so no row is passed undrawn", async () => {
  await withWindowed(10000, async (probe, steps) => {
    const drawn = await until(probe.deep(1000), 400);
    assertEquals(steps.length > 0 && steps.every((dy) => dy === g.window.innerHeight), true);
    // Four viewports a step would have passed row 1,000: its window is 1,200 px tall.
    assertEquals(drawn, (g.window.innerHeight + 2 * OVERSCAN_PX) / ROW_PX);
    assertEquals((view.querySelector('li[data-at="999"]') as Any).scrolls, [{ block: "start" }]);
  });
});

Deno.test("deep fails, naming the row, when a windowed list ends before it", async () => {
  await withWindowed(500, async (probe) => {
    assertEquals(await rejects(until(probe.deep(1000), 400)), "the page stopped scrolling at 24200 px before the library drew row 1000: 20 scrolls moved nothing");
  });
});

Deno.test("a scroll sample moves the page one viewport, and fails loudly when it moved nothing", async () => {
  await withWindowed(10000, async (probe) => {
    await until(probe.top());
    const d = await until(probe.scroll());
    assertEquals([g.window.scrollY, d.changed], [g.window.innerHeight, true]);
  });
  await withProbe(async (probe) => {
    assertEquals(await rejects(until(probe.scroll())), "the scroll moved nothing: the page stayed at 0 px");
  });
});

Deno.test("End on the focused first row moves the focus to the last row, in the sample", async () => {
  await withProbe(async (probe) => {
    await until(probe.top());
    assertEquals(doc.activeElement === rowOf("sha256:d"), true);
    const row = doc.activeElement as Any;
    row.dispatchEvent = (e: { type: string }) => doc.dispatch(row, e.type, e);
    const d = await until(probe.end());
    assertEquals([doc.activeElement === rowOf("sha256:a"), d.drew, d.changed], [true, true, true]);
  });
});

Deno.test("End with no row focused fails, saying so", async () => {
  await withProbe(async (probe) => {
    doc.activeElement = null;
    assertEquals(await rejects(probe.end()), "no focused row for End");
  });
});

Deno.test("a sort sample clicks the title column's sort button: the list redraws by title, and back by the sort it had", async () => {
  await withProbe(async (probe) => {
    const was = probe.sortNow();
    assertEquals(was, { by: "added", dir: "desc" });
    const d = await until(probe.sort());
    assertEquals([d.changed, d.drew, probe.sortNow()], [true, true, { by: "title", dir: "asc" }]);
    assertEquals(probe.drawnRows().map((r) => r.hash), HASHES);
    await until(probe.sort());
    assertEquals(probe.sortNow(), { by: "title", dir: "desc" });
    await until(probe.setSort(was));
    assertEquals(probe.drawnRows().map((r) => r.hash), [...HASHES].reverse());
  });
});

Deno.test("a served catalogue is what the page loads, and the node's own comes back when it stops", async () => {
  await withProbe(async (probe) => {
    const pad = (real: unknown[], n: number) => [...real, ...Array.from({ length: n - real.length }, (_, i) => ({ ...(real[0] as object), hash: "sha256:5e" + i }))];
    assertEquals(await until(probe.catalogue(6, pad)), 6);
    assertEquals(probe.drawnRows().length, 6);
    assertEquals(await until(probe.catalogue(null, pad)), 4);
  });
});

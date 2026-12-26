/// <reference lib="deno.ns" />
// The library measurement's probe (measure/libraryProbe.ts) in the console's own page: core.js,
// lists.js, narrow.js and trackList.js's real DOM list on an in-memory page (fakeBrowser.ts, its
// MutationObserver told of every change as a browser's is) behind a faked node, the gate and the
// probe installed as the harness installs them. The library route here stands in for views.js
// viewLibrary's Tracks tab: trackList.js's sortable list of the sorted catalogue, drawn again on
// "tracks" and "sort", as narrowedView does. Time moves only by frames (measureFrames.ts), with
// timeouts that run once their time has come, so a settle's 5 s is 500 frames.
//
// A mark is the console's own actions.mark over POST /api/marks, timed from its answer; settle waits
// for the catalogue reload and says when none came; End is a keydown on the focused row that lands
// the focus on the last row; a sort sample is the title button's click; the drawn rows are read
// from the list.
import { Browser, type El, install } from "./fakeBrowser.ts";
import { assertEquals, fakeNode } from "./fakeNode.ts";
import { FRAME_MS, pageTime } from "./measureFrames.ts";
import { installGate } from "../measure/gate.ts";
import { installLibraryProbe, type LibraryProbe } from "../measure/libraryProbe.ts";
import { PLACE } from "../measure/libraryPlan.ts";

// deno-lint-ignore no-explicit-any
type Any = any;
const g = globalThis as Any;

const doc = new Browser();
install(doc, { mutations: "recorded" });
const time = pageTime(doc, { timers: true });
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
const lists = await import("../static/js/lists.js");
const { trackList } = await import("../static/js/trackList.js");
const { setSort } = await import("../static/js/narrow.js");
const { sortTracks, placeholderTrack } = await import("../static/js/logic.js");

const HASHES = ["sha256:a", "sha256:b", "sha256:c", "sha256:d"];
const TRACKS = HASHES.map((h, i) => ({ ...placeholderTrack(h), title: "Song " + h.slice(-1), artist: "Artist", added: "2026-12-0" + (i + 1) + "T00:00:00Z", marks: [] as string[] }));

lists.init();
core.route("library/:tab?", (root: El) => {
  const box = doc.el("div");
  root.append(box);
  let list: { destroy(): void } | null = null;
  const draw = () => {
    list?.destroy();
    box.innerHTML = "";
    const sorted = sortTracks(core.catalogue(), core.store.sort.by, core.store.sort.dir);
    list = trackList(box, sorted, { listId: "library", sortable: true, onSort: (by: string) => setSort(by), storage: { get: () => null, set() {} } });
  };
  draw();
  core.onView("tracks", draw);
  core.onView("sort", draw);
});

/** The node's catalogue as GET /api/tracks answers it, with the marks POST /api/marks changed. */
const marks = new Map(HASHES.map((h) => [h, [] as string[]]));
const tracks = () => TRACKS.map((t) => ({ ...t, marks: marks.get(t.hash)!.slice() }));

/** The gate and the probe on the library's page, the node faked; the page's frames and fetch as they were after `fn`. */
async function withProbe(fn: (probe: LibraryProbe, node: ReturnType<typeof fakeNode>) => Promise<void>): Promise<void> {
  for (const h of HASHES) marks.set(h, []);
  const node = fakeNode({});
  Object.defineProperty(node.answers, "GET /api/tracks", { get: () => ({ status: 200, body: tracks() }) });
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
  const kept = { raf: g.requestAnimationFrame, caf: g.cancelAnimationFrame };
  try {
    installGate();
    await core.loadCatalogue();
    hash = PLACE.route;
    core.renderRoute();
    await installLibraryProbe(PLACE);
    const probe = g.__library as LibraryProbe;
    await until(probe.show());
    await fn(probe, node);
  } finally {
    node.restore();
    Object.assign(g, { requestAnimationFrame: kept.raf, cancelAnimationFrame: kept.caf });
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
    // The row says so: lists.js repaints its heart in place (_msync), the change the sample watched.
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

Deno.test("settle says the catalogue reload came once it does, and that none came after 5 s", async () => {
  await withProbe(async (probe) => {
    const waiting = probe.settle();
    for (let i = 0; i < 20; i++) await frame();
    core.loadCatalogue();
    assertEquals(await until(waiting, 50), true);
    const t0 = time.now();
    assertEquals(await until(probe.settle(), 700), false);
    assertEquals(time.now() - t0 >= 5000, true);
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

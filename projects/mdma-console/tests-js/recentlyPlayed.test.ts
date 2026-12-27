/// <reference lib="deno.ns" />
// Deno.test's types; deno.json leaves deno.ns out so browser code can't use Deno
// Recently played's root (recentlyPlayed.ts, #274 S3.1) on a fake page: what it draws from the pages it
// is fed, what More and Retry ask, and that a feed with nothing new draws nothing again. The section on
// `#/queue`, with the real loader and a faked node, is queueView.test.ts.
import { assertEquals } from "./fakeNode.ts";
import { Browser } from "./fakeBrowser.ts";
import { type Pages, type Play, recentlyPlayed, type Source } from "../static/js/recentlyPlayed.ts";
import { placeholderTrack } from "../static/js/logic.js";
import { handFrames } from "./handFrames.ts";

const A = "sha256:a", B = "sha256:b";
const NOW = 60 * 60_000;
const LOADED: Pages = { loaded: true, busy: false, error: null, failed: null, more: false };

const fed = (plays: Play[], pages: Partial<Pages> = {}, now = NOW): Source => ({
  plays,
  pages: { ...LOADED, ...pages },
  now,
  player: { state: "idle", now: null, queue: [], output: null, muted: null, preview: null },
  tracks: new Map([A, B].map((h) => [h, { ...placeholderTrack(h), title: "Song " + h.slice(-1) }])),
  macros: [],
  notation: "camelot",
  sort: { by: "added", dir: "desc" } as const,
});

/** The root on a fake page, its frames run when a test says; what it asked of the loader is collected. */
function mounted(first: Source) {
  const doc = new Browser();
  const box = doc.el("section", { class: "qhistory" });
  doc.body.append(box);
  const frames: (() => void)[] = [];
  const loads: string[] = [];
  const root = recentlyPlayed(box as unknown as HTMLElement, first, {}, {
    doc,
    frames: handFrames(doc, (draw) => frames.push(draw)),
    report: (error) => {
      throw error;
    },
    node: { queue: () => Promise.resolve(), mark: () => {}, preview: () => {}, editor: () => {}, menu: () => {} },
    storage: { get: () => null, set: () => {} },
    remPx: () => 16,
    sort: () => {},
    lists: { add: () => () => {} },
    load: (op) => loads.push(op),
  });
  const frame = () => {
    while (frames.length) frames.splice(0).forEach((f) => f());
  };
  frame();
  const feed = (s: Source) => {
    root.dispatch({ type: "history-synced", ...s });
    frame();
  };
  const button = () => box.querySelector(".more-history");
  return { doc, box, root, frame, feed, loads, button };
}

const two: Play[] = [{ hash: A, at_ms: NOW - 3 * 60_000 }, { hash: B, at_ms: NOW - 2 * 3_600_000 }];

Deno.test("Recently played draws its label, a row per play with when it was played, and the count", () => {
  const p = mounted(fed(two));
  const rows = p.box.querySelectorAll("li[data-at]").map((li) => [li.dataset.at, li.querySelector(".trow")!.dataset.mid, li.querySelector(".played-at")!.textContent]);
  assertEquals([p.box.querySelector(".q-label")!.textContent, rows, p.box.querySelector(".loadmore")!.textContent, p.button()], [
    "Recently played",
    [["0", A, "3 min ago"], ["1", B, "2 h ago"]],
    "2 tracks",
    null,
  ]);
});

Deno.test("nothing played yet says so once loaded, and nothing before", () => {
  const before = mounted(fed([], { loaded: false, busy: true }));
  const none = mounted(fed([]));
  assertEquals([before.box.querySelector(".empty"), none.box.querySelector(".empty")!.textContent], [null, "Nothing played yetTracks you play show up here."]);
});

Deno.test("More asks for the next page, and says it loads while it does; a press meanwhile asks nothing", () => {
  const p = mounted(fed(two, { more: true }));
  const label = p.button()!.textContent;
  p.button()!.click();
  p.feed(fed(two, { more: true, busy: true }));
  const busy = [p.button()!.textContent, p.button()!.getAttribute("disabled")];
  p.button()!.click();
  p.feed(fed([...two, { hash: A, at_ms: 0 }]));
  assertEquals([label, busy, p.loads, p.box.querySelectorAll("li[data-at]").length, p.button()], ["More", ["Loading…", "disabled"], ["more"], 3, null]);
});

Deno.test("a failed page keeps the rows, says why, and Retry runs again what failed", () => {
  const p = mounted(fed(two, { error: "The node is not answering.", failed: "more", more: true }));
  const note = p.box.querySelector('[role="status"]')!.textContent;
  p.button()!.click();
  assertEquals([note, p.button()!.textContent, p.loads, p.box.querySelectorAll("li[data-at]").length], ["Could not read the historyThe node is not answering.", "Retry", ["retry"], 2]);
});

Deno.test("a feed with the same plays, pages and words changes no node", () => {
  const p = mounted(fed(two));
  let changed = 0;
  const watch = { target: p.box, changed: () => void changed++ };
  p.doc.recorders.add(watch);
  try {
    p.feed(fed(two, {}, NOW + 10_000)); // a player event: later, but every row says the same
  } finally {
    p.doc.recorders.delete(watch);
  }
  assertEquals(changed, 0);
});

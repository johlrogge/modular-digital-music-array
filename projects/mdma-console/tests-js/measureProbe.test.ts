/// <reference lib="deno.ns" />
// The Up next measurement's probe (measure/probe.ts) in the console's own page: queue.js's real rows
// on an in-memory page (fakeBrowser.ts) behind a faked node, the probe installed as the harness
// installs it. An Alt-move's answer (`keyed`) waits for the edit's answer however long the node takes
// (on stage2, about 15 s at 967 rows, #279), says from its status whether the node took it, and
// fails at once, with the reason, when the key sent no edit or the edit got no answer.
import { Browser, install } from "./fakeBrowser.ts";
import { type Answer, assertEquals, fakeNode, settle } from "./fakeNode.ts";
import { type EditAnswer, installGate, installProbe, type Probe } from "../measure/probe.ts";

const doc = new Browser();
install(doc);
const panel = doc.el("div", { class: "q-panel", "data-queue": "" });
doc.body.append(
  doc.el("aside", { id: "view" }, panel),
  doc.el("div", { id: "overlays" }),
  doc.el("div", { id: "toast" }, doc.el("span", { id: "toast-msg" }), doc.el("button", { id: "toast-act" })),
);
// The probe finds the console's modules where the page's app.js came from: here, the same files the test imports.
const app = doc.el("script", { type: "module" });
app.src = import.meta.resolve("../static/js/app.js");
const pageQuery = doc.querySelector.bind(doc);
doc.querySelector = (selector: string) => (selector.startsWith("script") ? app : pageQuery(selector));

const core = await import("../static/js/core.js");
const lists = await import("../static/js/lists.js");
const queue = await import("../static/js/queue.js");
const { placeholderTrack } = await import("../static/js/logic.js");
core.init();
lists.init();
queue.init();

const EDIT = "POST /api/queue/edit";
const A = "sha256:a", B = "sha256:b", C = "sha256:c";
for (const hash of [A, B, C]) core.store.tracks.set(hash, { ...placeholderTrack(hash), title: "Song " + hash.slice(-1), artist: "Artist" });

/** Up next is `hashes`, drawn. */
function queued(hashes: string[]): void {
  (core.store.player as { queue: string[] }).queue = hashes.slice();
  core.emit("queue");
  doc.animate();
}

type Node = ReturnType<typeof fakeNode>;

/**
 * The probe on the page, the node answering each edit with `answer` (null: offline), or holding it
 * until the test releases it (`held`); restored after `fn`.
 */
async function withProbe(answer: Answer | null, fn: (probe: Probe, node: Node) => Promise<void>, held = false): Promise<void> {
  const node = fakeNode(answer ? { [EDIT]: answer } : {}, held ? [EDIT] : []);
  try {
    installGate();
    await installProbe();
    queued([A, B, C]);
    await fn((globalThis as unknown as { __upnext: Probe }).__upnext, node);
  } finally {
    node.restore();
    doc.activeElement = null;
  }
}

/** Alt+`key` on row `at`, as the harness presses it: focus, arm, the key, then the answer. */
function altMove(probe: Probe, at: number, key: "ArrowUp" | "ArrowDown"): Promise<EditAnswer> {
  assertEquals(probe.focusRow(at), true);
  probe.armKey();
  doc.press(key, { altKey: true });
  return probe.keyed();
}

/** The answer of an Alt-move once its edit's answer is in and the frame after it painted. */
async function answered(move: Promise<EditAnswer>): Promise<EditAnswer> {
  await settle();
  doc.animate();
  return await move;
}

async function rejects(p: Promise<unknown>): Promise<string> {
  try {
    await p;
  } catch (e) {
    return e instanceof Error ? e.message : String(e);
  }
  throw new Error("expected a rejection");
}

Deno.test("an Alt-move answers once its edit is answered and drawn, however long the node takes: taken on a 2xx", async () => {
  const swapped = { status: 200, body: { queue: [B, A, C], previous: [A, B, C] } };
  await withProbe(swapped, async (probe, node) => {
    let done = false;
    const move = altMove(probe, 1, "ArrowUp").then((a) => ((done = true), a));
    // The node holds its answer, as stage2 does for about 15 s at 967 rows: the probe has nothing to give up on.
    await settle();
    doc.animate();
    await settle();
    assertEquals(done, false);
    node.release(EDIT);
    const a = await answered(move);
    assertEquals([a.ok, a.queue, typeof a.ms], [true, [B, A, C], "number"]);
    assertEquals(node.posts().map((p) => p.body), [{ expect: [A, B, C], queue: [B, A, C] }]);
  }, true);
});

Deno.test("an Alt-move the node refused (409) is not taken, with the queue the node said it holds", async () => {
  await withProbe({ status: 409, body: { error: "stale", queue: [C] } }, async (probe) => {
    const a = await answered(altMove(probe, 1, "ArrowUp"));
    assertEquals([a.ok, a.queue, typeof a.ms], [false, [C], "number"]);
  });
});

Deno.test("an Alt-move that failed on the node (502) is not taken, and the page's Up next stays as it was", async () => {
  await withProbe({ status: 502, body: { error: "playback did not answer" } }, async (probe) => {
    const a = await answered(altMove(probe, 1, "ArrowUp"));
    assertEquals([a.ok, a.queue], [false, [A, B, C]]);
  });
});

Deno.test("an Alt-move whose edit got no answer fails with why, without waiting", async () => {
  await withProbe(null, async (probe) => {
    const why = await rejects(altMove(probe, 1, "ArrowUp"));
    assertEquals(why.startsWith("the edit got no answer: "), true);
  });
});

Deno.test("an Alt-move whose key sent no edit (Alt+Up on the first row) fails at once, saying so", async () => {
  await withProbe({ status: 200, body: { queue: [A, B, C] } }, async (probe, node) => {
    const why = await rejects(altMove(probe, 0, "ArrowUp"));
    assertEquals(why, "the key sent no edit: no POST /api/queue/edit started while it was handled");
    assertEquals(node.posts().length, 0);
  });
});

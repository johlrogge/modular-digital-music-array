/// <reference lib="deno.ns" />
// Deno.test's types; deno.json leaves deno.ns out so browser code can't use Deno
// The Up next count pill ([data-qcount]) follows the queue through the page's own wiring: queue.js
// init() subscribes to the "queue" event, and a queue insert or Play now applies the node's queue.
// On an in-memory page (fakeBrowser.ts) behind a faked node. The Up next panel's redraws are in
// queueRows.test.ts.
import { Browser, install } from "./fakeBrowser.ts";
import { type Answer, assertEquals, fakeNode } from "./fakeNode.ts";

const doc = new Browser();
install(doc);
const pill = doc.el("span", { class: "pill", "data-qcount": "", hidden: "" });
doc.body.append(
  pill,
  doc.el("div", { id: "overlays" }),
  doc.el("div", { id: "toast" }, doc.el("span", { id: "toast-msg" }), doc.el("button", { id: "toast-act" })),
);

// Imported once the page is there, and wired as app.js wires it.
const core = await import("../static/js/core.js");
const queue = await import("../static/js/queue.js");
core.init();
queue.init();

const track = (hash: string) => ({ hash, title: hash, artist: "A", album: "B", key: null });
const shown = () => [pill.textContent, pill.hidden];

/** Run `fn` from an empty Up next, with a node that answers each queue insert with `body`. */
async function withNode(body: unknown, fn: () => Promise<void> | void): Promise<void> {
  const answer: Answer = { status: 200, body };
  const node = fakeNode({ "POST /api/queue": answer });
  core.setQueueClock(() => 0);
  core.resetQueueGuard();
  core.applyQueue([]);
  try {
    await fn();
  } finally {
    node.restore();
    core.applyQueue([]);
  }
}

Deno.test("the pill shows the Up next count after a queue insert", async () => {
  await withNode({ queued: 2, queue: ["sha256:a", "sha256:b"] }, async () => {
    assertEquals(shown(), ["", true]);
    await core.actions.queueLast(core.setOf([track("sha256:a"), track("sha256:b")]), "two");
    assertEquals(shown(), ["2", false]);
  });
});

Deno.test("the pill shows the Up next count after Play now", async () => {
  await withNode({ queued: 3, queue: ["sha256:b", "sha256:c"], previous: [] }, async () => {
    await core.actions.playNow(core.setOf([track("sha256:a"), track("sha256:b"), track("sha256:c")]), "three");
    assertEquals(shown(), ["2", false]);
  });
});

Deno.test("the pills are found once, when the page starts: a change of Up next searches the page for none", async () => {
  await withNode({}, () => {
    const asked: string[] = [];
    const all = doc.querySelectorAll.bind(doc);
    doc.querySelectorAll = (selector: string) => (asked.push(selector), all(selector));
    try {
      core.applyQueue(["sha256:a", "sha256:b"]);
    } finally {
      doc.querySelectorAll = all;
    }
    assertEquals([shown(), asked.filter((s) => s.includes("data-qcount"))], [["2", false], []]);
  });
});

Deno.test("an emptied Up next hides the pill", async () => {
  await withNode({}, () => {
    core.applyQueue(["sha256:a"]);
    assertEquals(shown(), ["1", false]);
    core.applyQueue([]);
    assertEquals(shown(), ["", true]);
  });
});

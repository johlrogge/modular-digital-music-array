// The Up next count pill ([data-qcount]) follows the queue through the page's own wiring: queue.js
// init() subscribes to the "queue" event, and a queue insert or Play now applies the node's queue.
import { actions, setOf, store, setQueueClock, resetQueueGuard, applyQueue } from "../static/js/core.js";
import { init } from "../static/js/queue.js";

function same(actual, expected) {
  const [a, e] = [JSON.stringify(actual), JSON.stringify(expected)];
  if (a !== e) throw new Error("expected " + e + ", got " + a);
}

const track = (hash) => ({ hash, title: hash, artist: "A", album: "B", key: null });

let wired = false;

/** Run `fn` with a pill on a page whose document knows only it, queue.js wired, and a node that answers `body`. */
async function withPill(body, fn) {
  const pill = { textContent: "", hidden: true };
  const saved = [globalThis.fetch, Object.getOwnPropertyDescriptor(globalThis, "document")];
  globalThis.fetch = () => Promise.resolve(new Response(JSON.stringify(body), { status: 200 }));
  Object.defineProperty(globalThis, "document", {
    value: { querySelectorAll: (sel) => (sel === "[data-qcount]" ? [pill] : []), addEventListener: () => {} },
    configurable: true,
    writable: true,
  });
  setQueueClock(() => 0);
  resetQueueGuard();
  store.player.queue = [];
  try {
    if (!wired) {
      init(); // the page's wiring: the listeners it adds stay for the rest of the file
      wired = true;
    }
    pill.textContent = "";
    pill.hidden = true;
    await fn(pill);
  } finally {
    globalThis.fetch = saved[0];
    if (saved[1]) Object.defineProperty(globalThis, "document", saved[1]);
    else delete globalThis.document;
    store.player.queue = [];
  }
}

/** The toast needs a page; the queue and its pill are what is asserted. */
const settled = (p) => p.catch(() => {});

Deno.test("the pill shows the Up next count after a queue insert", async () => {
  await withPill({ queued: 2, queue: ["sha256:a", "sha256:b"] }, async (pill) => {
    same(pill.hidden, true);
    await settled(actions.queueLast(setOf([track("sha256:a"), track("sha256:b")]), "two"));
    same([pill.textContent, pill.hidden], ["2", false]);
  });
});

Deno.test("the pill shows the Up next count after Play now", async () => {
  await withPill({ queued: 3, queue: ["sha256:b", "sha256:c"], previous: [] }, async (pill) => {
    await settled(actions.playNow(setOf([track("sha256:a"), track("sha256:b"), track("sha256:c")]), "three"));
    same([pill.textContent, pill.hidden], ["2", false]);
  });
});

Deno.test("an emptied Up next hides the pill", async () => {
  await withPill({}, (pill) => {
    applyQueue(["sha256:a"]);
    same([pill.textContent, pill.hidden], ["1", false]);
    applyQueue([]);
    same([pill.textContent, pill.hidden], ["", true]);
  });
});

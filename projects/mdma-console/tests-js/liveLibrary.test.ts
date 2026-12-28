/// <reference lib="deno.ns" />
// The library refreshes live (#192, #285): a Facts event on the page's event stream (core.js startSync,
// over /player/events) makes the page reload the catalogue once the stream has been quiet for 2 s, so a
// burst (a sync, an ingest) is one reload. A reload that fails says so. On an in-memory page, with a
// clock that moves only when the test says, and a node that answers GET /api/tracks.
import { Browser, install } from "./fakeBrowser.ts";
import { assertEquals } from "./fakeNode.ts";
import { on, startSync, store } from "../static/js/core.js";
import { init as initToast } from "../static/js/toast.js";

// deno-lint-ignore no-explicit-any
type Any = any;
const g = globalThis as Any;

const doc = new Browser();
install(doc);
doc.body.append(doc.el("div", { id: "toast" }));
initToast();

// The clock: a timeout runs once `pass` has moved past its time; a cleared one never does.
let now = 0;
let nextTimer = 1;
const timers = new Map<number, { at: number; fn: () => void }>();
g.setTimeout = (fn: () => void, ms = 0) => (timers.set(nextTimer, { at: now + ms, fn }), nextTimer++);
g.clearTimeout = (id: number) => void timers.delete(id);
/** Let `ms` pass, running each timeout as its time comes, and the answers it waits for. */
async function pass(ms: number) {
  const end = now + ms;
  for (;;) {
    const due = [...timers].filter(([, t]) => t.at <= end).sort((a, b) => a[1].at - b[1].at)[0];
    if (!due) break;
    timers.delete(due[0]);
    now = due[1].at;
    due[1].fn();
    for (let i = 0; i < 10; i++) await Promise.resolve();
  }
  now = end;
  for (let i = 0; i < 10; i++) await Promise.resolve();
}

// The node: GET /api/tracks answers `catalogue`, or 500 while `down`.
let catalogue: { hash: string; title: string }[] = [];
let down = false;
let asked = 0;
g.fetch = (url: string) => {
  if (!String(url).endsWith("/api/tracks")) return Promise.resolve(new Response("{}", { status: 404 }));
  asked++;
  return Promise.resolve(down ? new Response(JSON.stringify({ error: "library down" }), { status: 500 }) : new Response(JSON.stringify(catalogue), { status: 200 }));
};

// The page's event stream: the one startSync opens, spoken for by the test.
class FakeEventSource {
  static last: FakeEventSource | null = null;
  onopen: (() => void) | null = null;
  onerror: (() => void) | null = null;
  onmessage: ((m: { data: string }) => void) | null = null;
  constructor(public url: string) {
    FakeEventSource.last = this;
  }
  say(ev: unknown) {
    this.onmessage!({ data: JSON.stringify(ev) });
  }
}
g.EventSource = FakeEventSource;
startSync();
const stream = FakeEventSource.last!;

/** A Facts event of the owned log as the console relays it (main.rs relay_json: no `log`). */
const facts = (n: number) => ({ type: "FactsAsserted", entity: "sha256:t" + n, count: 3, cursor: "line:" + n });

Deno.test("the page listens on the console's event stream", () => {
  assertEquals(stream.url, "/player/events");
});

Deno.test("a burst of Facts events reloads the catalogue once, 2 s after the last", async () => {
  catalogue = [{ hash: "sha256:t1", title: "One" }];
  let redrawn = 0;
  const off = on("tracks", () => redrawn++);
  try {
    const before = asked;
    // A six-track release: an event every 300 ms, so the stream is never quiet for 2 s.
    for (let n = 1; n <= 6; n++) {
      stream.say(facts(n));
      await pass(300);
    }
    assertEquals(asked, before); // no reload while the burst goes on
    await pass(1600);
    assertEquals(asked, before); // none before 2 s of quiet
    catalogue = [...catalogue, { hash: "sha256:t6", title: "Six" }];
    await pass(200);
    assertEquals([asked - before, redrawn, store.order], [1, 1, ["sha256:t1", "sha256:t6"]]);
    await pass(10_000);
    assertEquals(asked - before, 1); // one reload per burst
  } finally {
    off();
  }
});

Deno.test("another log's Facts event reloads nothing", async () => {
  const before = asked;
  stream.say({ ...facts(9), log: "recordings" });
  await pass(5000);
  assertEquals(asked, before);
});

Deno.test("a reload that fails says so, and the next burst's reload brings the library back", async () => {
  down = true;
  const before = asked;
  stream.say(facts(7));
  await pass(2000);
  doc.animate();
  assertEquals([asked - before, doc.querySelector("#toast-msg")!.textContent], [1, "Couldn't load the library"]);
  down = false;
  catalogue = [{ hash: "sha256:t8", title: "Eight" }];
  stream.say(facts(8));
  await pass(2000);
  assertEquals([asked - before, store.order], [2, ["sha256:t8"]]);
});

/// <reference lib="deno.ns" />
// The library refreshes live (#192, #285): a Facts event on the page's event stream (core.js startSync,
// over /player/events) makes the page reload the catalogue once the stream has been quiet for 2 s, so a
// burst (a sync, an ingest) is one reload. A reload that fails says so. When the console's bridge joined
// the node's events again (a gateway restart), the page fetches the player and the catalogue again.
// On an in-memory page whose time moves only by frames (measureFrames.ts, FRAME_MS each), behind a
// node that answers GET /api/tracks and GET /api/player. Each test starts from a quiet, loaded page.
import { Browser, install } from "./fakeBrowser.ts";
import { assertEquals } from "./fakeNode.ts";
import { FRAME_MS, pageTime } from "./measureFrames.ts";
import { loadCatalogue, on, startSync, store } from "../static/js/core.js";
import { init as initToast } from "../static/js/toast.js";

// deno-lint-ignore no-explicit-any
type Any = any;
const g = globalThis as Any;

const doc = new Browser();
install(doc);
const time = pageTime(doc, { timers: true });
doc.body.append(doc.el("div", { id: "toast" }));
initToast();

/** Let `ms` pass, frame by frame: timeouts run as their time comes, and the answers they wait for. */
async function pass(ms: number) {
  for (let i = 0; i < ms / FRAME_MS; i++) await time.frame();
}

// The node: GET /api/tracks answers `catalogue`, or 500 while `down`; asks are counted.
let catalogue: { hash: string; title: string }[] = [];
let down = false;
const asked = { tracks: 0, player: 0 };
const idle = { state: "idle", now: null, queue: [], output: "running" };
g.fetch = (url: string) => {
  const json = (body: unknown, status = 200) => Promise.resolve(new Response(JSON.stringify(body), { status }));
  if (String(url).endsWith("/api/player")) return asked.player++, json(idle);
  if (!String(url).endsWith("/api/tracks")) return json({}, 404);
  asked.tracks++;
  return down ? json({ error: "library down" }, 500) : json(catalogue);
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

/** A quiet page with `tracks` loaded: what an earlier test left due has run, its toast is gone, and the counts start at 0. */
async function fresh(tracks: string[]) {
  down = false;
  catalogue = tracks.map((hash) => ({ hash, title: hash }));
  await pass(7000); // longer than the debounce (2 s) and the longest toast (6 s)
  await loadCatalogue(); // a load that works also lets the next failure toast again
  asked.tracks = 0;
  asked.player = 0;
}

/** The toast as shown: its words while it is on, else null. */
const toastShown = () => (doc.querySelector(".toast")?.classList.contains("on") ? doc.querySelector("#toast-msg")!.textContent : null);

Deno.test("the page listens on the console's event stream", () => {
  assertEquals(stream.url, "/player/events");
});

Deno.test("a burst of Facts events reloads the catalogue once, 2 s after the last", async () => {
  await fresh(["sha256:t1"]);
  let redrawn = 0;
  const off = on("tracks", () => redrawn++);
  try {
    // A six-track release: an event every 300 ms, so the stream is never quiet for 2 s.
    for (let n = 1; n <= 6; n++) {
      stream.say(facts(n));
      await pass(300);
    }
    assertEquals(asked.tracks, 0); // no reload while the burst goes on
    await pass(1600);
    assertEquals(asked.tracks, 0); // none before 2 s of quiet
    catalogue = [...catalogue, { hash: "sha256:t6", title: "Six" }];
    await pass(200);
    assertEquals([asked.tracks, redrawn, store.order], [1, 1, ["sha256:t1", "sha256:t6"]]);
    await pass(5000);
    assertEquals(asked.tracks, 1); // one reload per burst
  } finally {
    off();
  }
});

Deno.test("another log's Facts event reloads nothing", async () => {
  await fresh(["sha256:t1"]);
  stream.say({ ...facts(9), log: "recordings" });
  await pass(5000);
  assertEquals(asked.tracks, 0);
});

Deno.test("a reload that fails says so, and the next burst's reload brings the library back", async () => {
  await fresh(["sha256:t1"]);
  assertEquals(toastShown(), null);
  down = true;
  stream.say(facts(7));
  await pass(2000 + FRAME_MS); // the reload's failure is drawn in the frame after it
  assertEquals([asked.tracks, toastShown()], [1, "Couldn't load the library"]);
  down = false;
  catalogue = [{ hash: "sha256:t8", title: "Eight" }];
  stream.say(facts(8));
  await pass(2000);
  assertEquals([asked.tracks, store.order], [2, ["sha256:t8"]]);
});

Deno.test("a resync (the bridge joined the node's events again) fetches the player now and the catalogue 2 s later", async () => {
  await fresh(["sha256:t1"]);
  catalogue = [...catalogue, { hash: "sha256:t2", title: "Two" }];
  stream.say({ type: "Resync" });
  await pass(FRAME_MS);
  assertEquals(asked, { tracks: 0, player: 1 });
  await pass(2000);
  assertEquals([asked, store.order], [{ tracks: 1, player: 1 }, ["sha256:t1", "sha256:t2"]]);
});

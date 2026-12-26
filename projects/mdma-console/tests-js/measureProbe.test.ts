/// <reference lib="deno.ns" />
// The Up next measurement's probe (measure/probe.ts) in the console's own page: queue.js's real view
// and upNext.ts's real panel on an in-memory page (fakeBrowser.ts, its MutationObserver told of
// every change as a browser's is) behind a faked node, the gate and the probe installed as the
// harness installs them. Time, frames and the paint after them move only when a test says (`frame`):
// a frame first drains the microtasks the task before it left, as a browser does at the end of every
// task, then runs the frame callbacks, then the microtasks (the mutation records), then the messages a
// paint posts, then the tasks a test put after it. So a sample's time is a count of frames.
//
// A sample ends at the paint after the last change of its target or the last frame callback its call
// asked for, not at the first frame after its call. A timed edit holds every other answer and server
// event from its send, so a QueueChanged cannot draw the queue before the edit's answer does. An
// Alt-move's answer (`keyed`) waits for the edit's answer however long the node takes (#279), says
// from its status whether the node took it, and fails at once, with the reason, when the key sent no
// edit or the edit got no answer.
import { Browser, type El, install } from "./fakeBrowser.ts";
import { type Answer, assertEquals, fakeNode, settle } from "./fakeNode.ts";
import { type Drawn, type EditAnswer, installGate, installProbe, type Probe } from "../measure/probe.ts";
import { places, type Target } from "../measure/upnextPlan.ts";

// deno-lint-ignore no-explicit-any
type Any = any;
const g = globalThis as Any;

const doc = new Browser();
install(doc, { mutations: "recorded" });

/* ------------------------------------------------------------ time, frames, paints, tasks */

const FRAME_MS = 10;
let now = 0;
Object.defineProperty(performance, "now", { configurable: true, value: () => now });
// A paint's message (probe.ts afterPaint posts one from a frame callback): delivered by `frame`, after the frame.
const posted: (() => void)[] = [];
g.MessageChannel = class {
  port1 = { onmessage: null as (() => void) | null, close() {} };
  port2 = { postMessage: () => void posted.push(() => this.port1.onmessage?.()), close() {} };
};
let frames = 0;
const tasks = new Map<number, (() => void)[]>();
/** Run `fn` as a task after the paint of the `k`th frame from now: a long task the frame did not wait for. */
const later = (k: number, fn: () => void) => tasks.set(frames + k, [...(tasks.get(frames + k) ?? []), fn]);

/**
 * One frame: first the microtasks the task before it left (a browser drains them at the end of every
 * task, before any frame callback), then its callbacks, their mutation records, the paint's messages,
 * then the tasks after it.
 */
async function frame(): Promise<void> {
  await settle();
  frames++;
  now += FRAME_MS;
  doc.animate();
  await settle();
  for (const m of posted.splice(0)) m();
  await settle();
  for (const t of tasks.get(frames) ?? []) t();
  tasks.delete(frames);
  await settle();
}

/** `p`, once frames have let it settle (at most `max` of them). */
async function until<T>(p: Promise<T>, max = 50): Promise<T> {
  let over = false;
  const watched = p.finally(() => (over = true));
  for (let i = 0; i < max && !over; i++) await frame();
  if (!over) throw new Error("still under way after " + max + " frames");
  return watched;
}

/* ------------------------------------------------------------ the page */

const view = doc.el("section", { id: "view" });
const panel = doc.el("div", { class: "q-panel", "data-queue": "" });
const closeButton = doc.el("button", { "data-close-player": "" });
const player = doc.el("div", { id: "player" }, closeButton, doc.el("aside", { class: "side" }, doc.el("button", { "data-clear": "" }), panel));
const scrim = doc.el("div", { id: "scrim" });
const nowArea = doc.el("div", { class: "now", "data-open-player": "" });
// player.js's open and close, as its click listener does them (openPlayer refuses an idle player); counted.
const clicks: string[] = [];
nowArea.addEventListener("click", () => {
  clicks.push("open");
  if (core.store.player.state === "idle") return;
  player.classList.add("open");
  scrim.classList.add("on");
});
closeButton.addEventListener("click", () => {
  clicks.push("close");
  player.classList.remove("open");
  scrim.classList.remove("on");
});
// The stylesheet's part, as Chromium has it (app.css). The panel is `.q-panel{display:contents}`: it
// has no box of its own, so checkVisibility is false for it whatever is shown; its rows are drawn in
// the side's box, and its visibility is the player's (inherited). A closed player is visibility:
// hidden. Opening or closing it runs a transition (transform and opacity, .28 s): until it has
// ended, the player is taken as not shown (it starts at opacity 0), and the side in it with it.
const TRANSITION_FRAMES = 28;
let transition: { finished: Promise<void>; end: () => void; transitionProperty: string } | null = null;
/** Transitions that end only when a test ends them (`transition.end()`), not by time. */
let endless = false;
const open = () => player.classList.contains("open");
const setClass = player.setAttribute.bind(player);
player.setAttribute = (name: string, value: string) => {
  const was = open();
  setClass(name, value);
  if (open() === was) return;
  let end = () => {};
  const t = { finished: new Promise<void>((r) => (end = r)), end: () => {}, transitionProperty: "opacity" };
  t.end = () => {
    if (transition === t) transition = null;
    end();
  };
  transition = t;
  if (!endless) later(TRANSITION_FRAMES, t.end);
};
player.getAnimations = () => (transition ? [transition as unknown as Animation] : []);
const shownWithPlayer = () => open() && transition === null;
const side = player.querySelector(".side")!;
panel.checkVisibility = () => false;
panel.computedStyle = { display: "contents", get visibility() { return open() ? "visible" : "hidden"; } };
side.checkVisibility = shownWithPlayer;
player.checkVisibility = shownWithPlayer;
doc.body.append(
  nowArea,
  view,
  scrim,
  player,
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
const { PAGE: upNextPage } = await import("../static/js/upNext.ts");

// The address bar: a hash set fires hashchange in a task, as a browser's does. The page's own
// listeners come first (added at its start): the router draws the route, and player.js closes the
// full player; then the ones added since.
let hash = "#/queue";
const hashListeners: { fn: () => void; once: boolean }[] = [];
g.window.addEventListener = (type: string, fn: () => void, opts?: { once?: boolean }) => {
  if (type === "hashchange") hashListeners.push({ fn, once: !!opts?.once });
};
g.location = {
  get hash() {
    return hash;
  },
  set hash(h: string) {
    hash = h;
    later(1, () => {
      core.renderRoute();
      player.classList.remove("open");
      for (const l of hashListeners.splice(0)) l.fn(); // every one the probe adds is `once`
    });
  },
};
g.history = { replaceState: (_s: unknown, _t: string, h: string) => void (hash = h) };

core.init();
lists.init();
queue.init();
core.route("settings/:page?", (root: El) => root.append(doc.el("h1", {}, doc.el("span")))); // settings.js's place: no queue drawn
// The page's first route, drawn at its start as app.js's startRouter draws it. Without it the address bar says
// #/queue and nothing drew the view: a test that came first and showed the view found no route change to draw it.
core.renderRoute();

const EDIT = "POST /api/queue/edit";
const PLAYER = "GET /api/player";
const A = "sha256:a", B = "sha256:b", C = "sha256:c";
for (const hash of [A, B, C]) core.store.tracks.set(hash, { ...placeholderTrack(hash), title: "Song " + hash.slice(-1), artist: "Artist" });
(core.store as Any).order = [A, B, C];

/** Up next is `hashes`, drawn. */
function queued(hashes: string[]): void {
  (core.store.player as { queue: string[] }).queue = hashes.slice();
  core.emit("queue");
  doc.animate();
}

/** A server event stream the test speaks for: `say(type)` sends one. */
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

type Node = ReturnType<typeof fakeNode>;

/**
 * The gate and the probe on the page, the node answering with `answers` (an edit's held until the
 * test releases it, when `held`), showing `target`; the page's frames, fetch and event stream as
 * they were after `fn`.
 */
async function withProbe(
  target: Target,
  answers: Record<string, Answer>,
  fn: (probe: Probe, node: Node) => Promise<void>,
  held: string[] = [],
): Promise<void> {
  const node = fakeNode(answers, held);
  const kept = { raf: g.requestAnimationFrame, caf: g.cancelAnimationFrame, es: g.EventSource };
  g.EventSource = FakeEventSource;
  try {
    installGate();
    await installProbe(places());
    queued([A, B, C]);
    const probe = g.__upnext as Probe;
    await until(probe.show(target), 1100); // a page that never shows the target is given up on after 1000 frames
    await fn(probe, node);
  } finally {
    node.restore();
    Object.assign(g, { requestAnimationFrame: kept.raf, cancelAnimationFrame: kept.caf, EventSource: kept.es });
    doc.activeElement = null;
    transition?.end(); // its end was a task, cleared below
    tasks.clear();
    posted.splice(0);
  }
}

/** Alt+`key` on row `at` of the target, as the harness presses it: focus, arm, the key, then the answer. */
function altMove(probe: Probe, at: number, key: "ArrowUp" | "ArrowDown"): Promise<EditAnswer> {
  assertEquals(probe.focusRow(at), true);
  probe.armKey();
  doc.press(key, { altKey: true });
  return probe.keyed();
}

async function rejects(p: Promise<unknown>): Promise<string> {
  try {
    await p;
  } catch (e) {
    return e instanceof Error ? e.message : String(e);
  }
  throw new Error("expected a rejection");
}

const swapped = { status: 200, body: { queue: [B, A, C], previous: [A, B, C] } };

/* ------------------------------------------------------------ where a target is measured */

Deno.test("the panel is shown on the settings route with the player open, the closed panel there with it closed, and the view on the queue route", async () => {
  await withProbe("panel", {}, async (probe) => {
    assertEquals([hash, player.classList.contains("open"), view.querySelector(".qview") === null], ["#/settings", true, true]);
    clicks.length = 0;
    assertEquals(await until(probe.show("closed-panel")), null);
    // Closed with its close button, as a user closes it.
    assertEquals([hash, player.classList.contains("open"), view.querySelector(".qview") === null, clicks], ["#/settings", false, true, ["close"]]);
    await until(probe.show("view"));
    assertEquals([hash, player.classList.contains("open"), view.querySelector(".qview") !== null], ["#/queue", false, true]);
  });
});

Deno.test("on an idle node the player is opened with its classes, which the show says; the bar's click would not open it", async () => {
  // Idle, whatever a test before left: a timed edit's QueueChanged makes the page read the node's player, paused there.
  (core.store.player as { state: string }).state = "idle";
  await withProbe("view", {}, async (probe) => {
    clicks.length = 0;
    const note = await until(probe.show("panel"), 1100);
    assertEquals(note, "opened the full player with its classes (#player.open, #scrim.on): the node is idle, and player.js's openPlayer refuses an idle player");
    assertEquals([player.classList.contains("open"), scrim.classList.contains("on"), clicks], [true, true, []]);
  });
});

Deno.test("on a paused node the player is opened as a user opens it: a click on the bar's now-playing area", async () => {
  (core.store.player as { state: string }).state = "paused";
  try {
    await withProbe("view", {}, async (probe) => {
      clicks.length = 0;
      assertEquals(await until(probe.show("panel"), 1100), null);
      assertEquals([player.classList.contains("open"), clicks], [true, ["open"]]);
    });
  } finally {
    (core.store.player as { state: string }).state = "idle";
  }
});

Deno.test("a panel the page does not show fails the show, saying why", async () => {
  side.checkVisibility = () => false;
  try {
    const why = await rejects(withProbe("panel", {}, async () => {}));
    assertEquals(why, "could not show panel: #player [data-queue] is not shown");
  } finally {
    side.checkVisibility = shownWithPlayer;
  }
});

Deno.test("a panel hidden itself (visibility: hidden) in a shown box fails the show: it has no box, but its rows inherit its visibility", async () => {
  const kept = panel.computedStyle;
  panel.computedStyle = { display: "contents", visibility: "hidden" };
  try {
    const why = await rejects(withProbe("panel", {}, async () => {}));
    assertEquals([why, side.checkVisibility()], ["could not show panel: #player [data-queue] is not shown", true]);
  } finally {
    panel.computedStyle = kept;
  }
});

Deno.test("a closed panel that still shows fails the show: the closed player must hide it", async () => {
  const kept = panel.computedStyle;
  panel.computedStyle = { display: "contents", visibility: "visible" };
  side.checkVisibility = () => true;
  try {
    const why = await rejects(withProbe("closed-panel", {}, async () => {}));
    assertEquals(why, "could not show closed-panel: #player [data-queue] is shown");
  } finally {
    panel.computedStyle = kept;
    side.checkVisibility = shownWithPlayer;
  }
});

Deno.test("the probe asks whether the region's box is hidden or see-through, so a closed player counts as not shown", async () => {
  const asked: unknown[] = [];
  side.checkVisibility = (opts: unknown) => (asked.push(opts), shownWithPlayer());
  try {
    await withProbe("panel", {}, async () => {});
    assertEquals(asked.at(-1), { visibilityProperty: true, opacityProperty: true });
  } finally {
    side.checkVisibility = shownWithPlayer;
  }
});

Deno.test("the panel has no box of its own (display: contents), so Chromium never calls it visible: it is shown when the box its rows are drawn in is", async () => {
  await withProbe("panel", {}, async () => {
    assertEquals([panel.checkVisibility({ visibilityProperty: true, opacityProperty: true }), side.checkVisibility(), open()], [false, true, true]);
  });
});

/** `p`'s outcome so far: "pending", "resolved" or the rejection's message. */
function outcome(p: Promise<unknown>): () => string {
  let state = "pending";
  p.then(() => (state = "resolved"), (e) => (state = e instanceof Error ? e.message : String(e)));
  return () => state;
}

Deno.test("the show waits for the player's opening transition to end, however many frames it takes, then checks the panel", async () => {
  (core.store.player as { state: string }).state = "paused";
  try {
    await withProbe("view", {}, async (probe) => {
      endless = true;
      const shown = probe.show("panel");
      const state = outcome(shown);
      for (let i = 0; i < 400; i++) await frame(); // more frames than a transition takes, and less than 5 s of them
      assertEquals([state(), open(), transition !== null], ["pending", true, true]);
      transition!.end();
      assertEquals(await until(shown), null);
    });
  } finally {
    endless = false;
    (core.store.player as { state: string }).state = "idle";
  }
});

Deno.test("a transition of the player still running after 5 s fails the show, naming it", async () => {
  (core.store.player as { state: string }).state = "paused";
  try {
    await withProbe("view", {}, async (probe) => {
      endless = true;
      const t0 = now;
      const why = await rejects(until(probe.show("panel"), 600));
      assertEquals([why, now - t0 >= 5000], ["could not show panel: the full player's transitions (opacity) were still running after 5 s", true]);
    });
  } finally {
    endless = false;
    (core.store.player as { state: string }).state = "idle";
  }
});

/* ------------------------------------------------------------ the rows a target draws */

Deno.test("the drawn rows are the target's, by Up next index and track: the panel draws a page of a long Up next, the view its own rows", async () => {
  await withProbe("panel", {}, async (probe) => {
    assertEquals(probe.drawnRows(), [{ at: 0, hash: A }, { at: 1, hash: B }, { at: 2, hash: C }]);
    const long = Array.from({ length: 1000 }, (_, i) => [A, B, C][i % 3]);
    queued(long);
    const drawn = probe.drawnRows();
    assertEquals([drawn.length, drawn.every((d, i) => d.at === i && d.hash === long[i])], [upNextPage, true]);
    queued([A, B, C]);
    await until(probe.show("view"));
    assertEquals(probe.drawnRows(), [{ at: 0, hash: A }, { at: 1, hash: B }, { at: 2, hash: C }]);
  });
});

Deno.test("the view's drawn rows, its first row and the row an Alt-move focuses are its Up next list's, never Recently played's below it", async () => {
  // Recently played's rows are track rows with their own data-at (queue.js historySection), here C, B and A played.
  const plays = { status: 200, body: { plays: [{ hash: C, at_ms: 2 }, { hash: B, at_ms: 1 }, { hash: A, at_ms: 0 }], next: null } };
  await withProbe("view", { "GET /api/history?limit=50": plays }, async (probe) => {
    queued([B]);
    await until(probe.firstDraw()); // the route mounted anew: Recently played asks for its first page
    await until(settle());
    const history = view.querySelectorAll(".qhistory li[data-at] .trow[data-mid]").map((r) => r.dataset.mid);
    assertEquals(history, [C, B, A]);
    assertEquals(probe.drawnRows(), [{ at: 0, hash: B }]);
    // Up next has no row 1; Recently played has one, which is not the view's to focus.
    assertEquals(probe.focusRow(1), false);
    queued([]);
    const d = await until(probe.firstDraw());
    assertEquals(d.drew, false);
    queued([A, B, C]);
  });
});

/* ------------------------------------------------------------ what the view holds */

Deno.test("a view sample holds the closed panel's redraw: it ran, in a frame callback, before the sample ended", async () => {
  await withProbe("view", {}, async (probe) => {
    // The panel's count, not a row: a row nothing changed in is not drawn again (utsikt's memo).
    const label = panel.querySelector(".q-label")!;
    const drawn = label.textContent;
    (label.firstChild as Any).data = "drawn before the change";
    // Read the panel as the sample ends: nothing runs between its end and this. The view is on utsikt
    // (#274, S2): its no-change redraw reconciles to the same nodes, so it changed nothing there.
    const [d, panelLabel] = await until(probe.noChange().then((d) => [d, label.textContent] as const));
    assertEquals([d.changed, d.framed, panelLabel], [false, true, drawn]);
    assertEquals(player.classList.contains("open"), false);
  });
});

Deno.test("the closed panel alone: a one-row change redraws it though it is hidden, and a no-change redraw runs its draw and changes nothing", async () => {
  await withProbe("closed-panel", { [EDIT]: swapped }, async (probe) => {
    const a = await until(probe.timedEdit([A, B, C], [B, A, C]));
    assertEquals([a.ok, a.changed, a.framed, lists.rowAt(panel, 0)!.dataset.mid], [true, true, true, B]);
    const d = await until(probe.noChange());
    assertEquals([d.changed, d.framed], [false, true]);
  });
});

/* ------------------------------------------------------------ when a sample ends */

Deno.test("an edit's sample ends at the paint after its target's last change, not at the first frame after its answer", async () => {
  await withProbe("panel", { [EDIT]: swapped }, async (probe) => {
    const timed = probe.timedEdit([A, B, C], [B, A, C]);
    await settle(); // the answer is read: the sample starts here
    // The redraw goes on in a task after the first frame (a long task the frame did not wait for).
    later(1, () => panel.setAttribute("data-late", "1"));
    const a = await until(timed);
    assertEquals([a.ok, a.queue, a.ms, a.changed], [true, [B, A, C], 2 * FRAME_MS, true]);
  });
});

Deno.test("an edit's sample of the view ends once the view drew it, and says the view changed", async () => {
  await withProbe("view", { [EDIT]: swapped }, async (probe) => {
    const a = await until(probe.timedEdit([A, B, C], [B, A, C]));
    assertEquals([a.ok, a.ms, a.changed], [true, FRAME_MS, true]);
    assertEquals(lists.rowAt(view, 0)!.dataset.mid, B);
  });
});

Deno.test("a no-change redraw ends at the paint after the last frame callback it asked for, and may change nothing in the panel", async () => {
  await withProbe("panel", {}, async (probe) => {
    // A frame callback asked for after the first frame, in a task: still the redraw's, so still in the sample.
    const off = core.on("player", () => later(1, () => requestAnimationFrame(() => {})));
    try {
      const d: Drawn = await until(probe.noChange());
      assertEquals([d.ms, d.drew, d.changed], [2 * FRAME_MS, true, false]);
    } finally {
      off();
    }
  });
});

Deno.test("a no-change redraw that puts back what a draw left says the panel changed", async () => {
  await withProbe("panel", {}, async (probe) => {
    // The panel's count, not a row: a row nothing changed in is not drawn again (utsikt's memo).
    const label = panel.querySelector(".q-label")!;
    const drawn = label.textContent;
    (label.firstChild as Any).data = "drawn before the change";
    const d = await until(probe.noChange());
    assertEquals([d.ms, d.changed, label.textContent], [FRAME_MS, true, drawn]);
  });
});

Deno.test("a first draw of the view is the router mounting it: it changes the view and leaves a first row", async () => {
  await withProbe("view", {}, async (probe) => {
    const d = await until(probe.firstDraw());
    assertEquals([d.ms, d.drew, d.changed], [FRAME_MS, true, true]);
  });
});

Deno.test("a target that never stops changing fails the sample, naming its region", async () => {
  await withProbe("panel", {}, async (probe) => {
    const again = () => later(1, () => (panel.setAttribute("data-n", String(frames)), again()));
    again();
    const why = await rejects(until(probe.noChange(), 1100));
    assertEquals(why, "#player [data-queue] was still changing, or a frame callback was still asked for, after 1000 frames");
  });
});

/* ------------------------------------------------------------ the gate */

Deno.test("a timed edit holds every other answer and server event from its send until its sample ended; its own answer goes through", async () => {
  await withProbe("panel", { [EDIT]: swapped, [PLAYER]: { status: 200, body: { state: "paused", queue: [B, A, C] } } }, async (probe, node) => {
    const got: string[] = [];
    const es = new g.EventSource("/player/events");
    es.onmessage = () => got.push("event");
    // Before an edit is armed, nothing is held.
    await fetch("/api/player").then(() => got.push("answer before"));
    assertEquals(got, ["answer before"]);
    const timed = probe.timedEdit([A, B, C], [B, A, C]);
    await settle(); // sent, and held at the node
    FakeEventSource.last!.say({ type: "QueueChanged" });
    const player = fetch("/api/player").then(() => got.push("answer"));
    await settle();
    assertEquals(got, ["answer before"]);
    node.release(EDIT);
    const a = await until(timed);
    assertEquals([a.ok, a.ms, a.changed], [true, FRAME_MS, true]);
    await player;
    await settle();
    assertEquals(got, ["answer before", "event", "answer"]);
  }, [EDIT]);
});

/* ------------------------------------------------------------ Alt-moves */

Deno.test("an Alt-move answers once its edit is answered and drawn, however long the node takes: taken on a 2xx", async () => {
  await withProbe("panel", { [EDIT]: swapped }, async (probe, node) => {
    let done = false;
    const move = altMove(probe, 1, "ArrowUp").then((a) => ((done = true), a));
    // The node holds its answer, as stage2 did for about 15 s at 967 rows: the probe has nothing to give up on.
    for (let i = 0; i < 5; i++) await frame();
    assertEquals(done, false);
    node.release(EDIT);
    const a = await until(move);
    assertEquals([a.ok, a.queue, a.ms, a.changed], [true, [B, A, C], FRAME_MS, true]);
    assertEquals(node.posts().map((p) => p.body), [{ expect: [A, B, C], queue: [B, A, C] }]);
  }, [EDIT]);
});

Deno.test("an Alt-move in the view is timed until the view drew it", async () => {
  await withProbe("view", { [EDIT]: swapped }, async (probe) => {
    const a = await until(altMove(probe, 1, "ArrowUp"));
    assertEquals([a.ok, a.queue, a.changed], [true, [B, A, C], true]);
  });
});

Deno.test("an Alt-move the node refused (409) is not taken, with the queue the node said it holds", async () => {
  await withProbe("panel", { [EDIT]: { status: 409, body: { error: "stale", queue: [C] } } }, async (probe) => {
    const a = await until(altMove(probe, 1, "ArrowUp"));
    assertEquals([a.ok, a.queue, typeof a.ms], [false, [C], "number"]);
  });
});

Deno.test("an Alt-move that failed on the node (502) is not taken, and the page's Up next stays as it was", async () => {
  await withProbe("panel", { [EDIT]: { status: 502, body: { error: "playback did not answer" } } }, async (probe) => {
    const a = await until(altMove(probe, 1, "ArrowUp"));
    assertEquals([a.ok, a.queue], [false, [A, B, C]]);
  });
});

Deno.test("an Alt-move whose edit got no answer fails with why, without waiting, and leaves the gate open", async () => {
  await withProbe("panel", { [PLAYER]: { status: 200, body: {} } }, async (probe) => {
    const why = await rejects(altMove(probe, 1, "ArrowUp"));
    assertEquals(why.startsWith("the edit got no answer: "), true);
    let answered = false;
    await fetch("/api/player").then(() => (answered = true));
    assertEquals(answered, true);
  });
});

Deno.test("an Alt-move whose key sent no edit (Alt+Up on the first row) fails at once, saying so", async () => {
  await withProbe("panel", { [EDIT]: { status: 200, body: { queue: [A, B, C] } } }, async (probe, node) => {
    const why = await rejects(altMove(probe, 0, "ArrowUp"));
    assertEquals(why, "the key sent no edit: no POST /api/queue/edit started while it was handled");
    assertEquals(node.posts().length, 0);
  });
});

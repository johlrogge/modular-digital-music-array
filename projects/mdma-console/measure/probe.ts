// The page side of the Up next measurement, in two parts sent to the console's page as source text
// (`String(fn)`), so neither may use anything from this file's scope:
//
// - `installGate` runs before the page's own scripts (Page.addScriptToEvaluateOnNewDocument). It
//   wraps fetch and EventSource so that while it is held no answer and no server event reaches the
//   console: the Recently played page a first draw asks for, or a QueueChanged, lands after the
//   sample, never inside it, and never before an edit's own answer. It counts the requests in flight,
//   for `calm`, and it wraps requestAnimationFrame, so a sample knows when the frame callbacks its
//   call asked for (utsikt's draw is one) have run. The console's own code is not touched.
// - `installProbe` runs once the page has loaded, as `window.__upnext`. It imports the console's
//   modules from the URL the page loaded them from (so it shares their store and event bus) and
//   times what the console does. It never draws a row itself: the rows are whatever the deployed
//   console draws, the one variable of the measurement.
//
// A sample measures one target (upnextPlan.ts PLANS: the full player's panel open or closed, or the
// `#/queue` view with the closed panel beside it) and watches its region with a MutationObserver.
// Its time holds everything that runs until it ends, so the view's holds the closed panel's redraw. It spans from its start (the call that redraws,
// or for an edit the moment its answer's body has been read) to the first paint after the last of
// what the call caused: a change in the region, or a frame callback asked for since the start. A
// paint is a requestAnimationFrame callback posting a MessageChannel message, which runs after that
// frame's style, layout and paint. The sample goes on, frame by frame, until QUIET_FRAMES paints in
// a row find no change and no frame callback is left: the frames after the last change are not in
// its time. It says whether the region changed at all, and whether a watched frame callback ran; the
// run decides what a sample that changed nothing means (PLANS mayStayUnchanged): without a frame
// callback either, it is never taken for a draw.
//
// An edit's sample used to start at its answer while a QueueChanged from the server could get there
// first: the node tells the console of the new queue (SSE) as soon as playback has it, the console
// asks GET /api/player and draws the queue from that answer, and when that lands before the edit's
// own answer, the edit's answer changes nothing and the sample holds no redraw. So the gate is held
// from the moment a timed edit is sent, letting through only that edit's answer.
import type { DrawnRow, Place, Target } from "./upnextPlan.ts";

/** What the probe answers for a queue edit. */
export interface EditAnswer {
  /** Whether the node took the edit (a 2xx answer). */
  ok: boolean;
  /** The page's Up next once the answer was applied. */
  queue: string[];
  ms: number | null;
  /** Whether the edit changed the target's region (null: not timed). */
  changed: boolean | null;
  /** Whether a frame callback asked for in its sample ran (null: not timed). */
  framed: boolean | null;
}

/**
 * One sample of a draw: how long, whether Up next's first row was there at the end, whether the
 * target changed, and whether a frame callback asked for since its start ran (utsikt's draw is one).
 */
export interface Drawn {
  ms: number;
  drew: boolean;
  changed: boolean;
  framed: boolean;
}

/** The probe's methods, as the harness calls them through `window.__upnext`. */
export interface Probe {
  ready(queueLength: number, catalogueLength: number): Promise<{ asset: string }>;
  /** Put the page where `target` is measured; the samples from now on measure it. What it did that a user would not, or null. */
  show(target: Target): Promise<string | null>;
  edit(expect: string[], next: string[]): Promise<EditAnswer>;
  timedEdit(expect: string[], next: string[]): Promise<EditAnswer>;
  firstDraw(): Promise<Drawn>;
  noChange(): Promise<Drawn>;
  focusRow(at: number): boolean;
  armKey(): void;
  keyed(): Promise<EditAnswer>;
  calm(): Promise<void>;
  /** The rows the shown target draws, by their Up next index (`data-at`) and track (`data-mid`). */
  drawnRows(): DrawnRow[];
}

/** The gate, as the probe uses it (`window.__gate`). */
export interface Gate {
  /** Hold every answer and server event; one whose URL holds `except` goes through. */
  hold(except?: string): void;
  release(): void;
  inflight(): number;
  /** Count the frame callbacks asked for from now on, until `unwatchFrames`. */
  watchFrames(): FrameWatch;
  unwatchFrames(): void;
  /** Call `fn` after the next frame's paint (not a frame callback the watch counts). */
  afterPaint(fn: () => void): void;
}

/** The frame callbacks asked for while watched: how many have not run yet, and whether one ran since `ran` was last cleared. */
export interface FrameWatch {
  pending: Set<object>;
  ran: boolean;
}

// deno-lint-ignore no-explicit-any
type Any = any;

export function installGate(): void {
  const w = globalThis as Any;
  let held = false;
  let pass: string | null = null;
  let waiting: (() => void)[] = [];
  let inflight = 0;
  const open = (url: string) => (held && !(pass !== null && url.includes(pass)) ? new Promise<void>((r) => waiting.push(r)) : Promise.resolve());
  const raf0 = w.requestAnimationFrame.bind(w);
  const caf0 = w.cancelAnimationFrame.bind(w);
  let watch: FrameWatch | null = null;
  const byId = new Map<number, { watch: FrameWatch; entry: object }>();
  const gate: Gate = {
    hold: (except) => {
      held = true;
      pass = except ?? null;
    },
    release: () => {
      held = false;
      pass = null;
      const go = waiting;
      waiting = [];
      for (const f of go) f();
    },
    inflight: () => inflight,
    watchFrames: () => (watch = { pending: new Set(), ran: false }),
    unwatchFrames: () => void (watch = null),
    afterPaint: (fn) =>
      raf0(() => {
        const ch = new MessageChannel();
        ch.port1.onmessage = () => {
          ch.port1.close(); // done: an open port would keep a test's event loop alive
          ch.port2.close();
          fn();
        };
        ch.port2.postMessage(null);
      }),
  };
  w.__gate = gate;
  w.requestAnimationFrame = (callback: (t: number) => void) => {
    const mine = watch;
    const entry = {};
    const id: number = raf0((t: number) => {
      if (mine) {
        mine.pending.delete(entry);
        mine.ran = true;
      }
      byId.delete(id);
      callback(t);
    });
    if (mine) {
      mine.pending.add(entry);
      byId.set(id, { watch: mine, entry });
    }
    return id;
  };
  w.cancelAnimationFrame = (id: number) => {
    const asked = byId.get(id);
    if (asked) asked.watch.pending.delete(asked.entry);
    byId.delete(id);
    caf0(id);
  };
  const fetch0 = w.fetch.bind(w);
  w.fetch = async (...args: Any[]) => {
    const url = String(args[0] instanceof Request ? args[0].url : args[0]);
    inflight++;
    try {
      let res;
      try {
        res = await fetch0(...args);
      } catch (e) {
        await open(url);
        throw e;
      }
      await open(url);
      return res;
    } finally {
      inflight--;
    }
  };
  const ES = w.EventSource;
  if (ES) {
    // The console sets onopen, onerror and onmessage; each event reaches them once the gate is open.
    w.EventSource = class {
      real: Any;
      onopen: Any = null;
      onerror: Any = null;
      onmessage: Any = null;
      constructor(url: string, opts?: Any) {
        this.real = new ES(url, opts);
        for (const type of ["open", "error", "message"]) {
          this.real.addEventListener(type, (e: Any) =>
            open("").then(() => {
              const fn = (this as Any)["on" + type];
              if (fn) fn.call(this, e);
            }),
          );
        }
      }
      get readyState() {
        return this.real.readyState;
      }
      close() {
        this.real.close();
      }
    };
  }
}

export async function installProbe(places: Record<Target, Place>): Promise<string> {
  const w = globalThis as Any;
  const gate: Gate = w.__gate;
  if (!gate) throw new Error("no gate in the page: it must be installed before the page loads");
  const app = document.querySelector('script[type="module"][src*="/js/app.js"]') as HTMLScriptElement | null;
  if (!app) throw new Error("no app.js script: is this the console's page?");
  const base = app.src.replace(/app\.js(\?.*)?$/, "");
  const asset = (app.src.match(/\/static\/([^/]+)\/js\//) || [])[1] || "unknown";
  const core: Any = await import(base + "core.js");
  const lists: Any = await import(base + "lists.js");
  const store = core.store;
  const EDIT_PATH = "/api/queue/edit";
  // The queue view's rows box (queue.js): drawn on #/queue, and on no route the panel is measured on.
  const QUEUE_VIEW = places.view.rows;
  // Paints in a row with no change and no frame callback left, before a sample ends.
  const QUIET_FRAMES = 2;
  // Paints a sample may take before its target is called never settling; and a `show`, before its page is called not there.
  const MAX_FRAMES = 1000;
  // How long the full player's opening or closing may take (app.css: .32 s at most) before a show fails.
  const TRANSITIONS_MS = 5000;
  const same = (a: string[], b: string[]) => a.length === b.length && a.every((h, i) => h === b[i]);
  const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));
  const nextPaint = () => new Promise<void>((r) => gate.afterPaint(r));
  const view = () => document.querySelector("#view");
  let target: Target | null = null;
  const place = () => {
    if (!target) throw new Error("no target shown: call show first");
    return places[target];
  };
  const region = () => document.querySelector(place().region) as Element | null;
  // Up next's own rows in the target (Place.rows): never Recently played's, below the view's.
  const rowsBox = () => document.querySelector(place().rows) as Element | null;
  const drew = () => !!rowsBox() && !!lists.rowAt(rowsBox(), 0);
  // The rows' markup, as lists.js rowAt finds one: an <li data-at> holding a `.trow[data-mid]`.
  const DRAWN_ROW = "li[data-at] .trow[data-mid]";

  // One sample of the target (see the header): hold the gate, watch the region and the frame
  // callbacks, run `start`, end at the paint after the last of what it caused. Whether Up next's
  // first row is there is read before the gate opens again.
  let sampling = false;
  const sample = (start: () => void) =>
    new Promise<Drawn>((resolve, reject) => {
      const box = region();
      if (!box) {
        gate.release(); // an edit's hold, taken at its send, if this is an edit's sample
        reject(new Error("no " + target + " to watch: " + place().region + " is not on the page"));
        return;
      }
      sampling = true;
      gate.hold();
      const frames = gate.watchFrames();
      let active = false;
      let changed = false;
      let framed = false;
      const seen = new MutationObserver(() => {
        active = true;
        changed = true;
      });
      seen.observe(box, { childList: true, subtree: true, attributes: true, characterData: true });
      const t0 = performance.now();
      const done = (settle: () => void) => {
        seen.disconnect();
        gate.unwatchFrames();
        sampling = false;
        try {
          settle();
        } finally {
          gate.release(); // never left held: the page's answers and events would wait for good
        }
      };
      try {
        start();
      } catch (e) {
        done(() => reject(e));
        return;
      }
      let end = t0;
      let paints = 0;
      let quiet = 0;
      const step = () =>
        gate.afterPaint(() => {
          paints++;
          // The mutation records of the frame's work were delivered (microtasks) before this message.
          if (paints === 1 || active || frames.ran) {
            end = performance.now();
            quiet = 0;
          } else quiet++;
          if (frames.ran) framed = true;
          active = false;
          frames.ran = false;
          if (quiet >= QUIET_FRAMES && frames.pending.size === 0) {
            return done(() => resolve({ ms: end - t0, drew: drew(), changed, framed }));
          }
          if (paints >= MAX_FRAMES) {
            return done(() => reject(new Error(place().region + " was still changing, or a frame callback was still asked for, after " + MAX_FRAMES + " frames")));
          }
          step();
        });
      step();
    });

  // A timed edit holds the gate from its send (see the header), letting only its own answer through.
  // Its sample starts when that answer's body has been read: what follows, until the target has
  // drawn it, is the console applying the queue (applyQueue, the "queue" event, the rows). Its
  // outcome says whether the node took the edit (a 2xx answer); an edit whose request failed (no
  // answer at all) ends it with the error, so a wait for it never hangs.
  type Outcome = { drawn: Drawn; took: boolean } | { error: string };
  let armed: ((o: Outcome) => void) | null = null;
  let editsSent = 0;
  const fetch1 = w.fetch;
  w.fetch = async (...args: Any[]) => {
    const url = String(args[0] instanceof Request ? args[0].url : args[0]);
    const isEdit = url.includes(EDIT_PATH);
    if (isEdit) editsSent++;
    const timed = isEdit && armed !== null;
    if (timed) gate.hold(EDIT_PATH);
    let res: Any;
    try {
      res = await fetch1(...args);
    } catch (e) {
      const done = isEdit ? armed : null;
      if (done) {
        armed = null;
        if (!sampling) gate.release();
        done({ error: "the edit got no answer: " + String(e) });
      }
      throw e;
    }
    if (isEdit) {
      const text = res.text.bind(res);
      res.text = async () => {
        const body = await text();
        const done = armed;
        armed = null;
        if (done) {
          sample(() => {}).then(
            (drawn) => done({ drawn, took: res.ok }),
            (e) => done({ error: String(e instanceof Error ? e.message : e) }),
          );
        }
        return body;
      };
    }
    return res;
  };
  const arm = () => new Promise<Outcome>((r) => (armed = r));
  let keyedOutcome: Promise<Outcome> | null = null;
  let sentBeforeKey = 0;

  const edit = async (expect: string[], next: string[]) => {
    if (!same(store.player.queue, expect)) throw new Error("the page's Up next is not the one the edit expects");
    return await core.actions.editQueue(expect, next); // no message: no toast, as a fill is no one's edit
  };
  const answer = (ok: boolean, d: Drawn | null): EditAnswer => ({ ok, queue: store.player.queue.slice(), ms: d ? d.ms : null, changed: d ? d.changed : null, framed: d ? d.framed : null });

  // Whether `e` is shown: neither hidden nor see-through (checkVisibility). An element with
  // `display: contents` has no box of its own, and Chromium's checkVisibility is false for it
  // whatever is shown (the spec's first step: no associated box). The panel is one (app.css
  // `.q-panel`): its rows are drawn in its parent's box and inherit its visibility, so it is shown
  // when its own visibility is visible and its parent is shown.
  const isShown = (e: Element): boolean => {
    const style = getComputedStyle(e);
    if (style.display !== "contents") return e.checkVisibility({ visibilityProperty: true, opacityProperty: true });
    return style.visibility === "visible" && e.parentElement !== null && isShown(e.parentElement);
  };
  // Whether the page is where `t` is measured: its route, its region drawn and shown or hidden (a
  // closed player is hidden and see-through), the queue view drawn or not, and the player as the place says.
  const misplaced = (t: Target): string | null => {
    const p = places[t];
    const player = document.querySelector("#player");
    const box = document.querySelector(p.region);
    if (location.hash !== p.route) return "the page is at " + location.hash + ", not " + p.route;
    if (!box) return p.region + " is not on the page";
    if (isShown(box) !== p.shown) return p.region + (p.shown ? " is not shown" : " is shown");
    if (!!document.querySelector(QUEUE_VIEW) !== p.queueView) return "the queue view is " + (p.queueView ? "not " : "") + "drawn on " + p.route;
    if (!player || player.classList.contains("open") !== (p.player === "open")) return "the full player is not " + p.player;
    return null;
  };
  // The full player's opening or closing transitions (app.css `.player`, `.scrim`: transform and
  // opacity), waited out before the page is checked: right after the click the player is still at
  // opacity 0, and no sample may run while it fades. Bounded by time, not by frames: they come as
  // fast as the browser draws them here (cdp.ts), so a count of frames is no measure of time. null
  // once none runs; else what still runs after TRANSITIONS_MS, to fail the show with. A finished
  // transition leaves getAnimations(); so does a cancelled one (its class changed back), and the
  // check after this one finds the page as that left it.
  const transitionsEnded = async (els: Element[]): Promise<string | null> => {
    const t0 = performance.now();
    for (;;) {
      const running = els.flatMap((e) => e.getAnimations());
      if (!running.length) return null;
      if (performance.now() - t0 >= TRANSITIONS_MS) {
        const what = running.map((a: Any) => a.transitionProperty ?? a.animationName ?? a.id);
        return "the full player's transitions (" + what.join(", ") + ") were still running after " + TRANSITIONS_MS / 1000 + " s";
      }
      await nextPaint();
    }
  };
  const click = (selector: string) => {
    const el = document.querySelector(selector) as HTMLElement | null;
    if (!el) throw new Error("no " + selector + " on the page to click");
    el.click();
  };

  const probe: Probe = {
    async ready(queueLength, catalogueLength) {
      for (let i = 0; i < 300; i++) {
        if (store.order.length === catalogueLength && store.player.queue.length === queueLength && view()) return { asset };
        await sleep(100);
      }
      throw new Error("the page did not load the catalogue (" + store.order.length + " of " + catalogueLength + ") and Up next (" + store.player.queue.length + " of " + queueLength + ") in 30 s");
    },
    // The route by its hash, as a link does. The full player closed with its close button and opened
    // with the bar's now-playing area, as a user does (player.js). An idle node's player does not
    // open (openPlayer refuses it), and the harness measures idle nodes too: there it sets the classes
    // openPlayer sets, and says so (the note, for the log). Then the opening's or closing's
    // transitions are let end (transitionsEnded) before the page is checked.
    async show(t) {
      const p = places[t];
      const player = document.querySelector("#player") as Any;
      const scrim = document.querySelector("#scrim") as Any;
      if (!player || !scrim) throw new Error("no full player (#player, #scrim) on the page");
      target = t;
      let note: string | null = null;
      const isOpen = () => player.classList.contains("open");
      if (p.player === "closed" && isOpen()) click("[data-close-player]");
      if (location.hash !== p.route) {
        // The router draws the route on hashchange, and player.js closes the player on it: the
        // player is opened once their listeners (added at the page's start, so before this one) have run.
        const changed = new Promise<void>((r) => window.addEventListener("hashchange", () => r(), { once: true }));
        location.hash = p.route;
        await changed;
      }
      if (p.player === "open" && !isOpen()) {
        if (store.player.state !== "idle") click("[data-open-player]");
        else {
          player.classList.add("open");
          scrim.classList.add("on");
          note = "opened the full player with its classes (#player.open, #scrim.on): the node is idle, and player.js's openPlayer refuses an idle player";
        }
      }
      const running = await transitionsEnded([player, scrim]);
      if (running) throw new Error("could not show " + t + ": " + running);
      for (let i = 0; i < MAX_FRAMES && misplaced(t); i++) await nextPaint();
      const why = misplaced(t);
      if (why) throw new Error("could not show " + t + ": " + why);
      return note;
    },
    async edit(expect, next) {
      return answer(await edit(expect, next), null);
    },
    async timedEdit(expect, next) {
      const timed = arm();
      const ok = await edit(expect, next);
      const o = ok ? await timed : null;
      armed = null;
      if (o && "error" in o) throw new Error(o.error);
      return answer(ok, o ? o.drawn : null);
    },
    // A first draw: the target's route mounted anew, as opening it does (the router's own render).
    firstDraw() {
      history.replaceState(null, "", place().route);
      return sample(() => core.renderRoute());
    },
    // A redraw with nothing changed: what every "player" event (a mute, a state change) asks of Up next.
    noChange: () => sample(() => core.emit("player")),
    focusRow(at) {
      const box = rowsBox();
      const row = box && lists.rowAt(box, at);
      if (!row) return false;
      row.focus({ preventScroll: true });
      return row.contains(document.activeElement);
    },
    armKey() {
      sentBeforeKey = editsSent;
      keyedOutcome = arm();
    },
    // Called once the key was handled: DevTools answers a key event after the page's handlers ran,
    // and the row's handler starts its edit's request at once. No deadline of its own: the harness
    // bounds every page call with one timeout (run.ts), and an edit of a long Up next takes the
    // node seconds to answer (#279: a library request per row).
    async keyed() {
      const outcome = keyedOutcome;
      keyedOutcome = null;
      if (!outcome) throw new Error("armKey first");
      if (editsSent === sentBeforeKey) {
        armed = null;
        throw new Error("the key sent no edit: no POST /api/queue/edit started while it was handled");
      }
      const o = await outcome;
      if ("error" in o) throw new Error(o.error);
      // The edit's own continuation ran before the paints that ended the sample.
      return answer(o.took, o.drawn);
    },
    drawnRows() {
      const box = rowsBox();
      if (!box) throw new Error("no " + target + " rows to read: " + place().rows + " is not on the page");
      return [...box.querySelectorAll<HTMLElement>(DRAWN_ROW)].map((row) => ({
        at: Number((row.closest("li[data-at]") as HTMLElement).dataset.at),
        hash: row.dataset.mid as string,
      }));
    },
    // Between samples: no request in flight, then a frame and 50 ms, twice in a row, so one sample's
    // aftermath (a Recently played page, a refetched player) never lands in the next.
    async calm() {
      let quiet = 0;
      for (let i = 0; i < 200 && quiet < 2; i++) {
        await new Promise((r) => requestAnimationFrame(() => setTimeout(r, 50)));
        quiet = gate.inflight() === 0 ? quiet + 1 : 0;
      }
      if (quiet < 2) throw new Error("the page never went quiet: " + gate.inflight() + " request(s) still in flight");
    },
  };
  w.__upnext = probe;
  return asset;
}

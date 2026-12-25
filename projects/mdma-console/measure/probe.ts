// The page side of the Up next measurement, in two parts sent to the console's page as source text
// (`String(fn)`), so neither may use anything from this file's scope:
//
// - `installGate` runs before the page's own scripts (Page.addScriptToEvaluateOnNewDocument). It
//   wraps fetch and EventSource so that while a sample runs no answer and no server event reaches
//   the console: the Recently played page a first draw asks for, or a QueueChanged, lands after the
//   sample, never inside it. It also counts the requests in flight, for `calm`.
// - `installProbe` runs once the page has loaded, as `window.__upnext`. It imports the console's
//   modules from the URL the page loaded them from (so it shares their store and event bus) and
//   times what the console does. It never draws a row itself: the rows are whatever the deployed
//   console draws, the one variable of the measurement.
//
// A sample spans from its start (the call that redraws, or for an edit the moment its answer's body
// has been read) to the next paint: a requestAnimationFrame callback posts a MessageChannel message,
// which runs after that frame's style, layout and paint. Every microtask the redraw queued has run
// before the frame.

/** What the probe answers for a queue edit. */
export interface EditAnswer {
  /** Whether the node took the edit (a 2xx answer). */
  ok: boolean;
  /** The page's Up next once the answer was applied. */
  queue: string[];
  ms: number | null;
}

/** One sample of a draw: how long, and whether Up next's first row was there at the end of it. */
export interface Drawn {
  ms: number;
  drew: boolean;
}

/** The probe's methods, as the harness calls them through `window.__upnext`. */
export interface Probe {
  ready(queueLength: number, catalogueLength: number): Promise<{ asset: string }>;
  edit(expect: string[], next: string[]): Promise<EditAnswer>;
  timedEdit(expect: string[], next: string[]): Promise<EditAnswer>;
  firstDraw(): Promise<Drawn>;
  noChange(): Promise<Drawn>;
  focusRow(at: number): boolean;
  armKey(): void;
  keyed(): Promise<EditAnswer>;
  calm(): Promise<void>;
}

// deno-lint-ignore no-explicit-any
type Any = any;

export function installGate(): void {
  const w = globalThis as Any;
  let held = false;
  let waiting: (() => void)[] = [];
  let inflight = 0;
  const open = () => (held ? new Promise<void>((r) => waiting.push(r)) : Promise.resolve());
  w.__gate = {
    hold: () => void (held = true),
    release: () => {
      held = false;
      const go = waiting;
      waiting = [];
      for (const f of go) f();
    },
    inflight: () => inflight,
  };
  const fetch0 = w.fetch.bind(w);
  w.fetch = async (...args: Any[]) => {
    inflight++;
    try {
      let res;
      try {
        res = await fetch0(...args);
      } catch (e) {
        await open();
        throw e;
      }
      await open();
      return res;
    } finally {
      inflight--;
    }
  };
  const ES = w.EventSource;
  if (ES) {
    // The console sets onopen, onerror and onmessage; each event reaches them once no sample runs.
    w.EventSource = class {
      real: Any;
      onopen: Any = null;
      onerror: Any = null;
      onmessage: Any = null;
      constructor(url: string, opts?: Any) {
        this.real = new ES(url, opts);
        for (const type of ["open", "error", "message"]) {
          this.real.addEventListener(type, (e: Any) =>
            open().then(() => {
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

export async function installProbe(): Promise<string> {
  const w = globalThis as Any;
  const gate = w.__gate;
  if (!gate) throw new Error("no gate in the page: it must be installed before the page loads");
  const app = document.querySelector('script[type="module"][src*="/js/app.js"]') as HTMLScriptElement | null;
  if (!app) throw new Error("no app.js script: is this the console's page?");
  const base = app.src.replace(/app\.js(\?.*)?$/, "");
  const asset = (app.src.match(/\/static\/([^/]+)\/js\//) || [])[1] || "unknown";
  const core: Any = await import(base + "core.js");
  const lists: Any = await import(base + "lists.js");
  const store = core.store;
  const same = (a: string[], b: string[]) => a.length === b.length && a.every((h, i) => h === b[i]);
  const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));
  const view = () => document.querySelector("#view");
  const drew = () => !!lists.rowAt(view(), 0);

  // One sample: hold the gate, run `start`, end after the next paint (see the header). Whether
  // Up next's first row is there is read before the gate opens again.
  const sample = (start: () => void) =>
    new Promise<Drawn>((resolve, reject) => {
      gate.hold();
      const t0 = performance.now();
      try {
        start();
      } catch (e) {
        gate.release();
        reject(e);
        return;
      }
      requestAnimationFrame(() => {
        const ch = new MessageChannel();
        ch.port1.onmessage = () => {
          const ms = performance.now() - t0;
          try {
            resolve({ ms, drew: drew() });
          } catch (e) {
            reject(e);
          } finally {
            gate.release(); // never left held: the page's answers and events would wait for good
          }
        };
        ch.port2.postMessage(null);
      });
    });

  // An edit's sample starts when its answer's body has been read: what follows, to the paint, is
  // the console applying the queue (applyQueue, the "queue" event, the rows). It says whether the
  // node took the edit (a 2xx answer).
  type Answered = Drawn & { took: boolean };
  let armed: ((d: Answered) => void) | null = null;
  const fetch1 = w.fetch;
  w.fetch = async (...args: Any[]) => {
    const res = await fetch1(...args);
    const url = String(args[0] instanceof Request ? args[0].url : args[0]);
    if (url.includes("/api/queue/edit")) {
      const text = res.text.bind(res);
      res.text = async () => {
        const body = await text();
        const done = armed;
        armed = null;
        if (done) sample(() => {}).then((d) => done({ ...d, took: res.ok }));
        return body;
      };
    }
    return res;
  };
  const arm = () => new Promise<Answered>((r) => (armed = r));
  let keyedDrawn: Promise<Answered> | null = null;

  const edit = async (expect: string[], next: string[]) => {
    if (!same(store.player.queue, expect)) throw new Error("the page's Up next is not the one the edit expects");
    return await core.actions.editQueue(expect, next); // no message: no toast, as a fill is no one's edit
  };
  const answer = (ok: boolean, d: Drawn | null): EditAnswer => ({ ok, queue: store.player.queue.slice(), ms: d ? d.ms : null });

  const probe: Probe = {
    async ready(queueLength, catalogueLength) {
      for (let i = 0; i < 300; i++) {
        if (store.order.length === catalogueLength && store.player.queue.length === queueLength && view()) return { asset };
        await sleep(100);
      }
      throw new Error("the page did not load the catalogue (" + store.order.length + " of " + catalogueLength + ") and Up next (" + store.player.queue.length + " of " + queueLength + ") in 30 s");
    },
    async edit(expect, next) {
      return answer(await edit(expect, next), null);
    },
    async timedEdit(expect, next) {
      const timed = arm();
      const ok = await edit(expect, next);
      const d = ok ? await timed : null;
      armed = null;
      return answer(ok, d);
    },
    // A first draw: the Up next view mounted anew, as opening it does (the router's own render).
    firstDraw() {
      history.replaceState(null, "", "#/queue");
      return sample(() => core.renderRoute());
    },
    // A redraw with nothing changed: what every "player" event (a mute, a state change) asks of Up next.
    noChange: () => sample(() => core.emit("player")),
    focusRow(at) {
      const row = lists.rowAt(view(), at);
      if (!row) return false;
      row.focus({ preventScroll: true });
      return row.contains(document.activeElement);
    },
    armKey() {
      keyedDrawn = arm();
    },
    // No deadline of its own: the harness bounds every page call with one timeout (run.ts), and an
    // edit of a long Up next takes the node seconds to answer (#279: a library request per row).
    async keyed() {
      if (!keyedDrawn) throw new Error("armKey first");
      const d = await keyedDrawn;
      keyedDrawn = null;
      // The edit's own continuation ran before the paint that ended the sample.
      return answer(d.took, d);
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

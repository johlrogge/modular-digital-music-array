// The page side of the Up next measurement: installed in the console's own page as
// `window.__upnext`, it imports the console's modules from the URL the page loaded them from (so it
// shares their store and event bus) and times what the console does. It never draws a row itself:
// the rows are whatever the deployed console draws, which is the one variable of the measurement.
//
// `installProbe` is sent to the page as source text (`String(installProbe)`), so it must not use
// anything from this file's scope.

/** What the probe answers for a queue edit. */
export interface EditAnswer {
  ok: boolean;
  queue: string[];
  ms: number | null;
}

/** The probe's methods, as the harness calls them through `window.__upnext`. */
export interface Probe {
  ready(queueLength: number, catalogueLength: number): Promise<{ asset: string }>;
  queue(): string[];
  edit(expect: string[], next: string[]): Promise<EditAnswer>;
  timedEdit(expect: string[], next: string[]): Promise<EditAnswer>;
  firstDraw(): Promise<number>;
  noChange(): Promise<number>;
  focusRow(at: number): boolean;
  armKey(): void;
  keyed(timeoutMs: number): Promise<EditAnswer>;
  calm(): Promise<void>;
}

// deno-lint-ignore no-explicit-any
type Any = any;

export async function installProbe(): Promise<string> {
  const w = globalThis as Any;
  const app = document.querySelector('script[type="module"][src*="/js/app.js"]') as HTMLScriptElement | null;
  if (!app) throw new Error("no app.js script: is this the console's page?");
  const base = app.src.replace(/app\.js(\?.*)?$/, "");
  const asset = (app.src.match(/\/static\/([^/]+)\/js\//) || [])[1] || "unknown";
  const core: Any = await import(base + "core.js");
  const lists: Any = await import(base + "lists.js");
  const store = core.store;
  const same = (a: string[], b: string[]) => a.length === b.length && a.every((h, i) => h === b[i]);
  const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));

  // Cost of a redraw: from its start to the end of the task it ran in, with the style and layout
  // it left forced. The next task begins after every microtask the redraw queued (a view's refresh
  // is a promise), so the setTimeout below runs once the redraw is done.
  const settle = (t0: number) =>
    new Promise<number>((r) =>
      setTimeout(() => {
        void document.body.offsetHeight;
        r(performance.now() - t0);
      }, 0),
    );

  // An edit's redraw starts when its answer's body has been read: everything after that, up to the
  // end of the task, is the console applying the queue (applyQueue, the "queue" event, the rows).
  let armed: ((ms: number) => void) | null = null;
  const origFetch = w.fetch.bind(w);
  w.fetch = async (...args: Any[]) => {
    const res = await origFetch(...args);
    const url = String(args[0] instanceof Request ? args[0].url : args[0]);
    if (url.includes("/api/queue/edit")) {
      const text = res.text.bind(res);
      res.text = async () => {
        const body = await text();
        const done = armed;
        armed = null;
        if (done) settle(performance.now()).then(done);
        return body;
      };
    }
    return res;
  };
  let keyedMs: Promise<number> | null = null;
  const arm = () => new Promise<number>((r) => (armed = r));

  const edit = async (expect: string[], next: string[]) => {
    if (!same(store.player.queue, expect)) throw new Error("the page's Up next is not the one the edit expects");
    const ok = await core.actions.editQueue(expect, next); // no message: no toast, as a fill is no user's edit
    return ok;
  };

  const probe: Probe = {
    async ready(queueLength, catalogueLength) {
      for (let i = 0; i < 300; i++) {
        if (store.order.length === catalogueLength && store.player.queue.length === queueLength && document.querySelector("#view")) return { asset };
        await sleep(100);
      }
      throw new Error("the page did not load the catalogue (" + store.order.length + " of " + catalogueLength + ") and Up next (" + store.player.queue.length + " of " + queueLength + ") in 30 s");
    },
    queue: () => store.player.queue.slice(),
    async edit(expect, next) {
      const ok = await edit(expect, next);
      return { ok, queue: store.player.queue.slice(), ms: null };
    },
    async timedEdit(expect, next) {
      const timed = arm();
      const ok = await edit(expect, next);
      const ms = ok ? await timed : null;
      armed = null;
      return { ok, queue: store.player.queue.slice(), ms };
    },
    // A first draw: the Up next view mounted anew, as opening it does (the router's own render).
    firstDraw() {
      history.replaceState(null, "", "#/queue");
      const t0 = performance.now();
      core.renderRoute();
      return settle(t0);
    },
    // A redraw with nothing changed: what every "player" event (a mute, a state change) asks of Up next.
    noChange() {
      const t0 = performance.now();
      core.emit("player");
      return settle(t0);
    },
    focusRow(at) {
      const row = lists.rowAt(document.querySelector("#view"), at);
      if (!row) return false;
      row.focus({ preventScroll: true });
      return row.contains(document.activeElement);
    },
    armKey() {
      keyedMs = arm();
    },
    async keyed(timeoutMs) {
      if (!keyedMs) throw new Error("armKey first");
      const ms = await Promise.race([keyedMs, sleep(timeoutMs).then(() => null)]);
      keyedMs = null;
      armed = null;
      // The edit's own continuation has run by now: the timer above fires after it.
      return { ok: ms !== null, queue: store.player.queue.slice(), ms };
    },
    // Between runs: let a frame and its paint pass, so one run's work never lands in the next.
    calm: () => new Promise((r) => requestAnimationFrame(() => setTimeout(r, 50))),
  };
  w.__upnext = probe;
  return asset;
}

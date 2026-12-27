// What every console measurement (#274) installs in the page before the page's own scripts
// (Page.addScriptToEvaluateOnNewDocument), as `window.__gate`. It is sent as source text
// (`String(installGate)`), so it may use nothing from this file's scope. The console's own code is not touched.
//
// - The gate: it wraps fetch and EventSource so that while it is held no answer and no server event
//   reaches the console: a page the draw asks for, or a QueueChanged, lands after the sample, never
//   inside it, and never before a timed call's own answer. It counts the requests in flight, for `calm`.
// - The frame watch: it wraps requestAnimationFrame, so a sample knows when the frame callbacks its
//   call asked for (utsikt's draw is one) have run. A frame the page asked for before the watch and
//   that has not run yet is watched too: utsikt's frame queue puts a draw asked for in it, not in a
//   frame of its own (a sibling root's viewport measure, #57, often asks for one just before).
// - The sample: from its start (the call that redraws, or for a timed call the moment its answer's
//   body has been read) to the first paint after the last of what the call caused: a change in the
//   watched region (a MutationObserver), or a watched frame callback. A paint is a
//   requestAnimationFrame callback posting a MessageChannel message, which runs after that frame's
//   style, layout and paint. The sample goes on, frame by frame, until QUIET_FRAMES paints in a row
//   find no change and no frame callback is left: the frames after the last change are not in its
//   time. It says whether the region changed at all, and whether a watched frame callback ran; the
//   harness's run decides what a sample that changed nothing means.
// - A timed call (`arm`): the gate is held from the moment the call's request is sent, letting only
//   its own answer through, and its sample starts once that answer's body has been read. That closes
//   the race where a server event (a QueueChanged, a Facts event) gets its own refetch drawn first.
// - What the console heard (`heard`): every server event the gate handed it, as it came, so a
//   probe can tell whether an event that makes the console refetch (a Facts event: the catalogue) came.
// - The served catalogue (`serveTracks`): while it is on, GET /api/tracks is answered from the
//   node's real answer and a function the harness gives (the library's made-up catalogue,
//   libraryPlan.ts syntheticCatalogue): only the browser sees it, nothing is written on the node.
// - A served answer (`serveGet`): a GET of one path answered by the gate itself with the JSON the
//   harness gives (the workbench's made-up playlist, workbenchPlan.ts servedPlaylist). It never reaches
//   the node, so the node holds nothing for it, and it is never held: it stands for no server event,
//   and the draw that asked for it is what a sample times.

/** One sample of a draw: how long, whether the harness's `drew` held at its end, whether the region changed, and whether a watched frame callback (asked for since its start, or not yet run at it) ran. */
export interface Drawn {
  ms: number;
  drew: boolean;
  changed: boolean;
  framed: boolean;
}

/** What a sample watches: the region's element (null: not on the page, `missing` says so), its name for the messages, and what `drew` reads before the gate opens again. */
export interface Watch {
  box: Element | null;
  region: string;
  missing: string;
  drew: () => boolean;
}

/** What a timed call ended with: its sample and whether the node took it (a 2xx), or why there is none. */
export type Outcome = { drawn: Drawn; took: boolean } | { error: string };

/** The gate, as the probes use it (`window.__gate`). */
export interface Gate {
  /** Hold every answer and server event; one whose URL holds `except` goes through. */
  hold(except?: string): void;
  release(): void;
  inflight(): number;
  /** How many requests whose URL holds `part` were sent since the gate was installed. */
  sent(part: string): number;
  /** Count the frame callbacks not yet run and those asked for from now on, until `unwatchFrames`. */
  watchFrames(): FrameWatch;
  unwatchFrames(): void;
  /** Call `fn` after the next frame's paint (not a frame callback the watch counts). */
  afterPaint(fn: () => void): void;
  /** One sample of `watch()`'s region: hold the gate, run `start`, end at the paint after the last of what it caused. */
  sample(watch: () => Watch, start: () => void): Promise<Drawn>;
  /**
   * Time the next request whose URL holds `path`: from its send the gate holds every other answer;
   * its sample of `watch()` starts once its answer's body has been read; `what` names the call where it got no answer. `disarm` drops an arm no request took.
   */
  arm(path: string, watch: () => Watch, what: string): Promise<Outcome>;
  disarm(): void;
  /** Between samples: no request in flight, then a frame and 50 ms, twice in a row. */
  calm(): Promise<void>;
  /** Answer GET /api/tracks with `serve(the node's answer)` from now on; null: the node's answer as it is. */
  serveTracks(serve: ((real: unknown[]) => unknown[]) | null): void;
  /** Answer every GET of `path` with `body` from now on, here, never asking the node; null: the node answers again. */
  serveGet(path: string, body: unknown): void;
  /** How many server events `match` holds were handed to the console since the gate was installed (after the gate let them through). */
  heard(match: (ev: Heard) => boolean): number;
}

/** A server event the console was handed, as it came (parsed from the stream's JSON). */
export interface Heard {
  type: string;
  [field: string]: unknown;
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
  // Paints in a row with no change and no frame callback left, before a sample ends.
  const QUIET_FRAMES = 2;
  // Paints a sample may take before its region is called never settling.
  const MAX_FRAMES = 1000;
  const TRACKS = "/api/tracks";
  let held = false;
  let pass: string | null = null;
  let waiting: (() => void)[] = [];
  let inflight = 0;
  const sentUrls: string[] = [];
  let serving: ((real: unknown[]) => unknown[]) | null = null;
  const served = new Map<string, string>();
  const heard: Heard[] = [];
  const open = (url: string) => (held && !(pass !== null && url.includes(pass)) ? new Promise<void>((r) => waiting.push(r)) : Promise.resolve());
  const raf0 = w.requestAnimationFrame.bind(w);
  const caf0 = w.cancelAnimationFrame.bind(w);
  let watch: FrameWatch | null = null;
  const byId = new Map<number, { watch: FrameWatch; entry: object }>();
  // Every frame the page asked for that has not run, watched or not: a watch takes them on.
  const outstanding = new Map<number, object>();
  const watched = (by: FrameWatch, id: number, entry: object) => {
    by.pending.add(entry);
    byId.set(id, { watch: by, entry });
  };
  let sampling = false;
  let armed: { path: string; watch: () => Watch; what: string; done: (o: Outcome) => void } | null = null;
  // The path of a URL as the console asks for it ("/api/tracks", or a full URL): no origin, no query.
  const pathOf = (url: string) => url.replace(/^[a-z]+:\/\/[^/]+/i, "").split(/[?#]/)[0];
  const methodOf = (args: Any[]) => String((args[1] && args[1].method) || (args[0] instanceof Request ? args[0].method : "GET")).toUpperCase();
  const json = (text: string) => new Response(text, { status: 200, headers: { "content-type": "application/json" } });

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
    sent: (part) => sentUrls.filter((u) => u.includes(part)).length,
    watchFrames: () => {
      const now: FrameWatch = { pending: new Set(), ran: false };
      for (const [id, entry] of outstanding) watched(now, id, entry);
      return (watch = now);
    },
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
    sample: (watched, start) =>
      new Promise<Drawn>((resolve, reject) => {
        const at = watched();
        if (!at.box) {
          gate.release(); // a timed call's hold, taken at its send, if this is its sample
          reject(new Error(at.missing));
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
        seen.observe(at.box, { childList: true, subtree: true, attributes: true, characterData: true });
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
              return done(() => resolve({ ms: end - t0, drew: at.drew(), changed, framed }));
            }
            if (paints >= MAX_FRAMES) {
              return done(() => reject(new Error(at.region + " was still changing, or a frame callback was still asked for, after " + MAX_FRAMES + " frames")));
            }
            step();
          });
        step();
      }),
    arm: (path, watched, what) => new Promise<Outcome>((done) => (armed = { path, watch: watched, what, done })),
    disarm: () => void (armed = null),
    async calm() {
      let quiet = 0;
      for (let i = 0; i < 200 && quiet < 2; i++) {
        await new Promise((r) => w.requestAnimationFrame(() => setTimeout(r, 50)));
        quiet = inflight === 0 ? quiet + 1 : 0;
      }
      if (quiet < 2) throw new Error("the page never went quiet: " + inflight + " request(s) still in flight");
    },
    serveTracks: (serve) => void (serving = serve),
    serveGet: (path, body) => void (body === null ? served.delete(path) : served.set(path, JSON.stringify(body))),
    heard: (match) => heard.filter(match).length,
  };
  w.__gate = gate;
  w.requestAnimationFrame = (callback: (t: number) => void) => {
    const entry = {};
    const id: number = raf0((t: number) => {
      const asked = byId.get(id);
      if (asked) {
        asked.watch.pending.delete(asked.entry);
        asked.watch.ran = true;
      }
      byId.delete(id);
      outstanding.delete(id);
      callback(t);
    });
    outstanding.set(id, entry);
    if (watch) watched(watch, id, entry);
    return id;
  };
  w.cancelAnimationFrame = (id: number) => {
    const asked = byId.get(id);
    if (asked) asked.watch.pending.delete(asked.entry);
    byId.delete(id);
    outstanding.delete(id);
    caf0(id);
  };
  const fetch0 = w.fetch.bind(w);
  // The node's answer, or for GET /api/tracks while a catalogue is served, that answer made into it.
  const answer = async (url: string, args: Any[]) => {
    const res = await fetch0(...args);
    const serve = serving;
    if (!serve || methodOf(args) !== "GET" || pathOf(url) !== TRACKS || !res.ok) return res;
    const real = JSON.parse(await res.text());
    return json(JSON.stringify(serve(real)));
  };
  const gated = async (url: string, args: Any[]) => {
    inflight++;
    try {
      let res;
      try {
        res = await answer(url, args);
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
  // A timed call (see the header): its request holds the gate from its send; once its answer's body
  // has been read, its sample starts: what follows, until the region has drawn it, is the console
  // applying the answer. A request that failed (no answer at all) ends the arm with the error, so a
  // wait for it never hangs.
  w.fetch = async (...args: Any[]) => {
    const url = String(args[0] instanceof Request ? args[0].url : args[0]);
    sentUrls.push(url);
    const own = methodOf(args) === "GET" ? served.get(pathOf(url)) : undefined;
    if (own !== undefined) return json(own);
    const mine = armed !== null && url.includes(armed.path) ? armed.path : null;
    if (mine) gate.hold(mine);
    let res: Any;
    try {
      res = await gated(url, args);
    } catch (e) {
      const a = mine !== null && armed && armed.path === mine ? armed : null;
      if (a) {
        armed = null;
        if (!sampling) gate.release();
        a.done({ error: a.what + " got no answer: " + String(e) });
      }
      throw e;
    }
    if (armed && url.includes(armed.path)) {
      const text = res.text.bind(res);
      res.text = async () => {
        const body = await text();
        const a = armed && url.includes(armed.path) ? armed : null;
        if (a) {
          armed = null;
          gate.sample(a.watch, () => {}).then(
            (drawn) => a.done({ drawn, took: res.ok }),
            (e) => a.done({ error: String(e instanceof Error ? e.message : e) }),
          );
        }
        return body;
      };
    }
    return res;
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
              if (type === "message") {
                try {
                  const ev = JSON.parse(e.data);
                  if (ev && typeof ev.type === "string") heard.push(ev);
                } catch {
                  /* a keepalive, as the console reads it */
                }
              }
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

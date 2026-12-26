// What every console measurement's run (#274: run.ts for Up next, libraryRun.ts for the library)
// shares: its time, the bound on each call, the requests to the node, and the rule that says
// whether a sample holds a draw. Tested in memory with a fake clock and a fake node.

/** The run's time: what time it is, a wait, and a timer that can be cancelled. All in ms. */
export interface Clock {
  now(): number;
  sleep(ms: number): Promise<void>;
  /** Run `fn` after `ms`; the function returned cancels it. */
  timer(ms: number, fn: () => void): () => void;
}

/** The real clock. */
export const realClock: Clock = {
  now: () => Date.now(),
  sleep: (ms) => new Promise((r) => setTimeout(r, ms)),
  timer: (ms, fn) => {
    const t = setTimeout(fn, ms);
    return () => clearTimeout(t);
  },
};

/**
 * `p`, unless `ms` pass first (a throw naming `what`) or `signal` aborts first ("interrupted"). What
 * `p` was doing is not stopped, only no longer waited for: the browser is closed after, and the
 * restore starts from what the node holds.
 */
export function within<T>(p: Promise<T>, what: string, ms: number, clock: Clock, signal?: AbortSignal): Promise<T> {
  if (signal?.aborted) return Promise.reject(new Error("interrupted"));
  return new Promise<T>((resolve, reject) => {
    let over = false;
    const finish = (settle: () => void) => {
      if (over) return;
      over = true;
      cancel();
      signal?.removeEventListener("abort", onAbort);
      settle();
    };
    const cancel = clock.timer(ms, () => finish(() => reject(new Error(what + " took over " + ms / 1000 + " s"))));
    const onAbort = () => finish(() => reject(new Error("interrupted")));
    signal?.addEventListener("abort", onAbort);
    p.then(
      (v) => finish(() => resolve(v)),
      (e) => finish(() => reject(e)),
    );
  });
}

export const message = (e: unknown): string => (e instanceof Error ? e.message : String(e));

/** Where the node answers and how long a request to it may take. */
export interface NodeAt {
  origin: string;
  callTimeoutMs: number;
  clock: Clock;
}

// Requests to the node are bounded by the timeout but not cut off by Ctrl-C: the restore makes them after it.
export function getJson<T>(at: NodeAt, path: string): Promise<T> {
  const get = async () => {
    const res = await fetch(at.origin + path);
    const text = await res.text();
    if (!res.ok) throw new Error("GET " + path + ": " + res.status + " " + text.slice(0, 300));
    return JSON.parse(text) as T;
  };
  return within(get(), "GET " + path, at.callTimeoutMs, at.clock);
}

/** POST `body` as JSON to `path`: the answer's body, or a throw with the node's status and words (`what` names the call). */
export function postJson<T>(at: NodeAt, path: string, body: unknown, what: string): Promise<T> {
  const post = async () => {
    const res = await fetch(at.origin + path, { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify(body) });
    const text = await res.text();
    if (!res.ok) throw new Error("the node refused " + what + ": " + res.status + " " + text.slice(0, 300));
    return (text ? JSON.parse(text) : null) as T;
  };
  return within(post(), "POST " + path, at.callTimeoutMs, at.clock);
}

/**
 * What one sample gave: how long, whether its call changed the target, whether a frame callback it
 * asked for ran, and for a draw whether the target's first row was there.
 */
export type Sampled = { ms: number | null; changed: boolean | null; framed: boolean | null; drew?: boolean };

/** What a target's plan says of a scenario's samples. */
export interface SampleRule {
  /** The target, as the messages name it. */
  name: string;
  /** What its rows are, as "drew no … row" says it ("Up next", "library"). */
  rows: string;
  /** It may leave the target's DOM as it was, if a frame callback ran in it (utsikt's draw). */
  mayStayUnchanged: boolean;
  /** It may change nothing and run no frame callback either: judged against the frame budget alone. */
  mayDrawNothing: boolean;
}

/**
 * The sample's time, or a throw naming the sample (`name`, sampleName): a call that was not timed,
 * a draw that left no row, or a call that changed nothing in its target where the rule says it
 * must: such a sample holds no draw of the target, so it is never kept, and never dropped either.
 */
export function judged(s: Sampled, rule: SampleRule, name: string): number {
  if (s.ms === null) throw new Error(name + " landed but was not timed");
  if (s.drew === false) throw new Error(name + " drew no " + rule.rows + " row");
  if (rule.mayDrawNothing) return s.ms;
  if (!s.changed && !rule.mayStayUnchanged) {
    throw new Error(name + " changed nothing in " + rule.name + ": its call gave no DOM mutation there, so the sample holds no draw of it");
  }
  // A sample that may change nothing must still show that its redraw ran: a frame callback (utsikt's draw).
  if (!s.changed && !s.framed) {
    throw new Error(name + " changed nothing in " + rule.name + " and ran no frame callback: nothing shows that its redraw ran, so the sample holds no draw of it");
  }
  return s.ms;
}

// What the page tests on utsikt share: a node faked behind a stubbed fetch, a wait for promises, and a
// check that compares as JSON.

export function assertEquals(actual: unknown, expected: unknown): void {
  const [a, e] = [JSON.stringify(actual), JSON.stringify(expected)];
  if (a !== e) throw new Error("expected " + e + ", got " + a);
}

/** An answer, or "offline" for a request that never reaches the node. */
export type Answer = { status: number; body: unknown } | "offline";

export interface Sent {
  path: string;
  method: string;
  body: unknown;
}

/**
 * A node that answers each request, by "<METHOD> <path>", from a copy of `answers` that the test may
 * change. One in `held` waits until `release(key)`. A key without an answer is offline.
 */
export function fakeNode(answers: Record<string, Answer>, held: string[] = []) {
  const mine = { ...answers };
  const sent: Sent[] = [];
  const waiting = new Map<string, (() => void)[]>();
  const original = globalThis.fetch;
  globalThis.fetch = ((path: string, init: RequestInit = {}) => {
    const method = init.method ?? "GET";
    sent.push({ path, method, body: init.body === undefined ? null : JSON.parse(String(init.body)) });
    const key = method + " " + path;
    const answer = () => {
      const a = mine[key];
      if (a === undefined || a === "offline") return Promise.reject(new TypeError("offline"));
      return Promise.resolve({
        ok: a.status >= 200 && a.status < 300,
        status: a.status,
        text: () => Promise.resolve(JSON.stringify(a.body)),
      } as Response);
    };
    if (!held.includes(key)) return answer();
    return new Promise<Response>((resolve, reject) => {
      waiting.set(key, [...(waiting.get(key) ?? []), () => answer().then(resolve, reject)]);
    });
  }) as typeof fetch;
  return {
    sent,
    posts: () => sent.filter((s) => s.method === "POST"),
    /** Answers every request to `key` that waits; later ones wait too. */
    release: (key: string) => {
      for (const go of waiting.get(key)?.splice(0) ?? []) go();
    },
    answers: mine,
    restore: () => (globalThis.fetch = original),
  };
}

/** Lets every promise that can settle settle: only microtasks are involved, so no timer is waited for. */
export async function settle(): Promise<void> {
  for (let i = 0; i < 50; i++) await Promise.resolve();
}

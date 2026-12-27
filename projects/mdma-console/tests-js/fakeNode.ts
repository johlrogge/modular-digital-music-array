// What the page tests on utsikt share: a node faked behind a stubbed fetch, a wait for promises, timers
// that run when the test says so, a check that compares as JSON and a page's markup as text.
import { FakeElement } from "./ui/dom.ts";

/** The element's tags, classes and roles, its children's in brackets. */
export function markup(e: FakeElement): string {
  const cls = e.getAttribute("class");
  const role = e.getAttribute("role");
  const kids = e.children.filter((c): c is FakeElement => c instanceof FakeElement).map(markup);
  return e.tag + (cls ? "." + cls.replace(/ /g, ".") : "") + (role ? "[" + role + "]" : "") +
    (kids.length ? "(" + kids.join(" ") + ")" : "");
}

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

/** A file by its name ("file cookies.json"). */
const fileNamed = (file: File): string => "file " + file.name;

/** A JSON body as its value; a form as its fields; a file, sent alone or in a form, by its name. */
function sentBody(body: RequestInit["body"]): unknown {
  if (body === undefined || body === null) return null;
  if (body instanceof File) return fileNamed(body);
  if (!(body instanceof FormData)) return JSON.parse(String(body));
  return Object.fromEntries([...body].map(([k, v]) => [k, typeof v === "string" ? v : fileNamed(v)]));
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
    sent.push({ path, method, body: sentBody(init.body) });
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

/** Timers as poll.js takes them (`env`), firing only when the test moves the clock, and the clock they read. */
export function clock() {
  let now = 0;
  let next = 0;
  const timers = new Map<number, { at: number; fn: () => void }>();
  const env = {
    setTimer: (fn: () => void, ms: number) => (timers.set(++next, { at: now + ms, fn }), next),
    clearTimer: (timer: unknown) => void timers.delete(timer as number),
    hidden: () => false,
    onVisibility: () => () => {},
  };
  return {
    env,
    now: () => now,
    /** Moves the clock by `ms`, firing each timer that comes due, and lets what it starts settle. */
    async pass(ms: number): Promise<void> {
      const end = now + ms;
      for (;;) {
        const due = [...timers].filter(([, t]) => t.at <= end).sort(([, a], [, b]) => a.at - b.at)[0];
        if (!due) break;
        timers.delete(due[0]);
        now = due[1].at;
        due[1].fn();
        await settle();
      }
      now = end;
    },
    waiting: () => timers.size,
  };
}

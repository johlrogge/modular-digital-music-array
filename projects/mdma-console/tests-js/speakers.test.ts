/// <reference lib="deno.ns" />
// Deno.test's types; deno.json leaves deno.ns out so browser code can't use Deno
// Settings > Speakers on utsikt: the page's loop, run against an in-memory DOM, a stubbed fetch and a
// schedule that draws when the test says so.
import { FakeDocument, type FakeElement } from "./ui/dom.ts";
import { type Action, speakersPage, type Speaker, type State, update } from "../static/js/speakers.ts";

function assertEquals(actual: unknown, expected: unknown): void {
  const [a, e] = [JSON.stringify(actual), JSON.stringify(expected)];
  if (a !== e) throw new Error("expected " + e + ", got " + a);
}

const OUTPUTS = [
  { name: "alsa_a", description: "Headphones" },
  { name: "alsa_b", description: null },
];

/** An answer, or "offline" for a request that never reaches the node. */
type Answer = { status: number; body: unknown } | "offline";

/** The node's answers, by "<METHOD> <path>". A POST is answered in each test. */
const LISTING: Record<string, Answer> = {
  "GET /player/audio-outputs": { status: 200, body: OUTPUTS },
  "GET /player/audio-output": { status: 200, body: { device_name: "alsa_a" } },
};

/** A node that answers each request from a copy of `answers`; one in `held` waits until `release(key)`. */
function fakeNode(answers: Record<string, Answer>, held: string[] = []) {
  const mine = { ...answers };
  const sent: { path: string; method: string; body: unknown }[] = [];
  const waiting = new Map<string, () => void>();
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
    return new Promise<Response>((resolve, reject) => waiting.set(key, () => answer().then(resolve, reject)));
  }) as typeof fetch;
  return {
    posts: () => sent.filter((s) => s.method === "POST"),
    release: (key: string) => waiting.get(key)?.(),
    answers: mine,
    restore: () => (globalThis.fetch = original),
  };
}

/** Lets every promise that can settle settle: only microtasks are involved, so no timer is waited for. */
async function settle(): Promise<void> {
  for (let i = 0; i < 50; i++) await Promise.resolve();
}

function page() {
  const doc = new FakeDocument();
  const root = doc.createElement("div");
  const body = doc.createElement("div");
  root.insertBefore(body, null);
  const draws: (() => void)[] = [];
  const said: string[] = [];
  const reported: unknown[] = [];
  speakersPage(body, doc, (draw) => draws.push(draw), (text) => said.push(text), (error) => reported.push(error));
  const draw = () => draws.splice(0).forEach((d) => d());
  /** What the loop caught being thrown, as text. A page that works reports nothing. */
  const reports = () => reported.map(String);
  const buttons = (): FakeElement[] => body.all("button").filter((b) => b.getAttribute("data-name") !== null);
  const pressed = () => buttons().filter((b) => b.getAttribute("aria-pressed") === "true").map((b) => b.getAttribute("data-name"));
  const busy = () => body.all("div")[0]!.getAttribute("aria-busy");
  return { doc, root, body, draw, said, reports, buttons, pressed, busy };
}

const OK_POST: Answer = { status: 200, body: { success: true } };

Deno.test("speakers: loading, then the speakers with the current one pressed", async () => {
  const node = fakeNode(LISTING, ["GET /player/audio-outputs"]);
  try {
    const p = page();
    p.draw();
    assertEquals(p.body.text, "Loading…");
    node.release("GET /player/audio-outputs");
    await settle();
    p.draw();
    assertEquals(p.buttons().map((b) => b.text), ["HeadphonesIn use", "alsa_b"]);
    assertEquals(p.pressed(), ["alsa_a"]);
    assertEquals(p.body.all("div")[0]!.getAttribute("aria-label"), "Audio output");
    assertEquals(p.busy(), null);
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

Deno.test("speakers: no speakers says so", async () => {
  const node = fakeNode({ ...LISTING, "GET /player/audio-outputs": { status: 200, body: [] } });
  try {
    const p = page();
    await settle();
    p.draw();
    assertEquals(p.body.text, "No speakers foundThe node reports no audio output devices.");
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

Deno.test("speakers: a failed load says why and Try again loads again", async () => {
  const node = fakeNode({ ...LISTING, "GET /player/audio-outputs": "offline" });
  try {
    const p = page();
    await settle();
    p.draw();
    assertEquals(p.body.text, "Couldn't load speakersThe node did not answer.Try again");
    node.answers["GET /player/audio-outputs"] = LISTING["GET /player/audio-outputs"]!;
    p.body.all("button").find((b) => b.text === "Try again")!.fire("click");
    p.draw();
    assertEquals(p.body.text, "Loading…");
    await settle();
    p.draw();
    assertEquals(p.pressed(), ["alsa_a"]);
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

Deno.test("speakers: a switch sends one POST however often it is pressed", async () => {
  const node = fakeNode({ ...LISTING, "POST /player/audio-output": OK_POST });
  try {
    const p = page();
    await settle();
    p.draw();
    const [current, other] = p.buttons();
    current!.fire("click"); // already the output: nothing is sent
    other!.fire("click");
    other!.fire("click");
    current!.fire("click");
    await settle();
    assertEquals(node.posts(), [{ path: "/player/audio-output", method: "POST", body: { device_name: "alsa_b" } }]);
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

Deno.test("speakers: a refusal leaves the old speaker pressed, the focus on the pressed button and a toast", async () => {
  const node = fakeNode({ ...LISTING, "POST /player/audio-output": { status: 500, body: { error: "no such device" } } });
  try {
    const p = page();
    await settle();
    p.draw();
    const other = p.buttons()[1]!;
    p.doc.activeElement = other;
    other.fire("click");
    p.draw();
    assertEquals(p.busy(), "true");
    await settle();
    p.draw();
    assertEquals(p.pressed(), ["alsa_a"]);
    assertEquals(p.busy(), null);
    assertEquals(p.doc.activeElement === other, true);
    assertEquals(p.buttons()[1] === other, true);
    assertEquals(p.said, ["Couldn't switch to alsa_b: no such device"]);
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

Deno.test("speakers: success moves the mark and keeps the focus", async () => {
  const node = fakeNode({ ...LISTING, "POST /player/audio-output": OK_POST });
  try {
    const p = page();
    await settle();
    p.draw();
    const other = p.buttons()[1]!;
    p.doc.activeElement = other;
    other.fire("click");
    await settle();
    p.draw();
    assertEquals(p.pressed(), ["alsa_b"]);
    assertEquals(p.buttons().map((b) => b.text), ["Headphones", "alsa_bIn use"]);
    assertEquals(p.doc.activeElement === other, true);
    assertEquals(p.said, ["Audio output changed to alsa_b"]);
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

Deno.test("speakers: what a draw throws goes to report, not out of the loop", async () => {
  const node = fakeNode(LISTING);
  try {
    const p = page();
    p.draw();
    assertEquals(p.body.text, "Loading…");
    p.doc.createElementNS = () => {
      throw new Error("no elements today");
    };
    await settle();
    p.draw();
    assertEquals(p.reports(), ["Error: no elements today"]);
  } finally {
    node.restore();
  }
});

Deno.test("speakers: an answer after leaving throws nothing and still toasts", async () => {
  const node = fakeNode({ ...LISTING, "POST /player/audio-output": OK_POST }, ["POST /player/audio-output"]);
  try {
    const p = page();
    await settle();
    p.draw();
    assertEquals(p.pressed(), ["alsa_a"]); // a real current speaker was loaded
    p.buttons()[1]!.fire("click");
    p.root.removeChild(p.body); // the person left the page
    node.release("POST /player/audio-output");
    await settle();
    p.draw();
    assertEquals(p.said, ["Audio output changed to alsa_b"]);
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

/* ------------------------------------------------------------ update, pure */

const A: Speaker = { name: "alsa_a", label: "Headphones" };
const B: Speaker = { name: "alsa_b", label: "alsa_b" };
const ready = (switching: Speaker | null = null): State => ({ kind: "ready", speakers: [A, B], current: "alsa_a", switching });

function assertStays(state: State, action: Action): void {
  const step = update(state, action);
  assertEquals(step, { state, effects: [] });
}

Deno.test("update: switched or refused with nothing switching changes nothing", () => {
  assertStays(ready(), { type: "switched" });
  assertStays(ready(), { type: "refused", error: { status: 500 } });
  assertStays({ kind: "loading" }, { type: "switched" });
});

Deno.test("update: retried while ready does not load", () => {
  assertStays(ready(), { type: "retried" });
});

Deno.test("update: chosen on the current speaker, during a switch or before loading does nothing", () => {
  assertStays(ready(), { type: "chosen", speaker: A });
  assertStays(ready(B), { type: "chosen", speaker: A });
  assertStays({ kind: "loading" }, { type: "chosen", speaker: B });
});

Deno.test("update: chosen starts one switch, and only switched changes the current speaker", () => {
  const chosen = update(ready(), { type: "chosen", speaker: B });
  assertEquals(chosen, { state: ready(B), effects: [{ type: "switch", speaker: B }] });
  const refused = update(chosen.state, { type: "refused", error: { status: 500, body: { error: "no such device" } } });
  assertEquals(refused, { state: ready(), effects: [{ type: "say", text: "Couldn't switch to alsa_b: no such device" }] });
  const switched = update(chosen.state, { type: "switched" });
  assertEquals(switched.state, { ...ready(), current: "alsa_b" });
});

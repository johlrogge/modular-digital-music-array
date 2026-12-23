/// <reference lib="deno.ns" />
// Deno.test's types; deno.json leaves deno.ns out so browser code can't use Deno
// Settings > About on utsikt: the page's loop, run against an in-memory DOM, a stubbed fetch, broken
// extension lines the test gives, and a schedule that draws when the test says so.
import { FakeDocument, FakeElement } from "./ui/dom.ts";
import { type Answer, assertEquals, fakeNode, settle } from "./fakeNode.ts";
import { aboutPage, type Action, init, type State, update } from "../static/js/about.ts";

const ok = (body: unknown): Answer => ({ status: 200, body });
const SIGNED_IN = ok({
  connected: true,
  authenticated: true,
  cookies_valid: true,
  downloads_active: 2,
  downloads_queued: 1,
  downloads_completed: 5,
  downloads_failed: 0,
});
const STATUS = "GET /bandcamp/status";

function page(broken: Promise<string[]> = Promise.resolve([])) {
  const doc = new FakeDocument();
  const root = doc.createElement("div");
  const body = doc.createElement("div");
  root.insertBefore(body, null);
  const draws: (() => void)[] = [];
  const reported: unknown[] = [];
  const leave = aboutPage(body, {
    doc,
    schedule: (draw) => draws.push(draw),
    report: (error) => reported.push(error),
    node: "mdma-stage2",
    version: "0.67.1",
    brokenLines: () => broken,
  });
  const draw = () => draws.splice(0).forEach((d) => d());
  /** Settles and draws. */
  const after = async () => {
    await settle();
    draw();
  };
  return {
    body,
    draw,
    after,
    leave,
    /** The description list, as "name: value" lines. */
    facts: () => {
      const kids = body.all("dl")[0]!.children as FakeElement[];
      const lines: string[] = [];
      for (let i = 0; i < kids.length; i += 2) lines.push(kids[i]!.text + ": " + kids[i + 1]!.text);
      return lines;
    },
    bandcamp: () => body.all("dd")[2]!.all("span")[0]!.text,
    /** The lines of the broken extensions. */
    broken: () => body.all("div").find((e) => e.getAttribute("role") === "status")!.all("p").map((p) => p.text),
    /** What the loop caught being thrown, as text. A page that works reports nothing. */
    reports: () => reported.map(String),
  };
}

/** The element's tags, classes and roles, its children's in brackets. */
function markup(e: FakeElement): string {
  const cls = e.getAttribute("class");
  const role = e.getAttribute("role");
  const kids = e.children.filter((c): c is FakeElement => c instanceof FakeElement).map(markup);
  return e.tag + (cls ? "." + cls.replace(/ /g, ".") : "") + (role ? "[" + role + "]" : "") +
    (kids.length ? "(" + kids.join(" ") + ")" : "");
}

Deno.test("about: loading, then the node, the version and the Bandcamp line", async () => {
  const node = fakeNode({ [STATUS]: SIGNED_IN }, [STATUS]);
  try {
    const p = page();
    p.draw();
    assertEquals(p.facts(), ["Node: mdma-stage2", "Console version: 0.67.1", "Bandcamp: Loading…"]);
    assertEquals(
      markup(p.body),
      "div(div.section(dl.kv(dt dd dt dd dt dd(span[status]))) div.section[status])",
    );
    node.release(STATUS);
    await p.after();
    assertEquals(p.bandcamp(), "Signed in · 2 active · 1 queued · 5 completed · 0 failed");
    assertEquals(node.sent.map((s) => s.method + " " + s.path), [STATUS]);
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

Deno.test("about: an expired cookie file is said on the Bandcamp line", async () => {
  const node = fakeNode({ [STATUS]: ok({ connected: true, authenticated: false, cookies_valid: false }) });
  try {
    const p = page();
    await p.after();
    assertEquals(
      p.bandcamp(),
      "Not signed in · 0 active · 0 queued · 0 completed · 0 failed · Cookie file expired or invalid",
    );
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

Deno.test("about: a Bandcamp that is not running says so", async () => {
  const node = fakeNode({ [STATUS]: { status: 503, body: { error: "bandcamp is down" } } });
  try {
    const p = page();
    await p.after();
    assertEquals(p.bandcamp(), "Bandcamp is not running");
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

Deno.test("about: a failed Bandcamp status says why", async () => {
  const node = fakeNode({ [STATUS]: "offline" });
  try {
    const p = page();
    await p.after();
    assertEquals(p.bandcamp(), "The node did not answer.");
    assertEquals(p.facts().slice(0, 2), ["Node: mdma-stage2", "Console version: 0.67.1"]);
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

Deno.test("about: one line per broken extension", async () => {
  const node = fakeNode({ [STATUS]: SIGNED_IN });
  try {
    const p = page(Promise.resolve(["mdma-usb: its console part failed to load", "mdma-x: no such page"]));
    p.draw();
    assertEquals(p.broken(), []);
    await p.after();
    assertEquals(p.broken(), ["mdma-usb: its console part failed to load", "mdma-x: no such page"]);
    assertEquals(p.body.all("p").map((e) => e.getAttribute("class")), ["sub", "sub"]);
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

Deno.test("about: a failed read of the extensions goes to report", async () => {
  const node = fakeNode({ [STATUS]: SIGNED_IN });
  try {
    const p = page(Promise.reject(new Error("no registry")));
    await p.after();
    assertEquals(p.broken(), []);
    assertEquals(p.reports(), ["Error: no registry"]);
  } finally {
    node.restore();
  }
});

Deno.test("about: answers after leaving change nothing", async () => {
  const node = fakeNode({ [STATUS]: SIGNED_IN }, [STATUS]);
  try {
    let give: (lines: string[]) => void = () => {};
    const p = page(new Promise((resolve) => (give = resolve)));
    p.draw();
    p.leave();
    node.release(STATUS);
    give(["mdma-usb: its console part failed to load"]);
    await p.after();
    assertEquals(p.bandcamp(), "Loading…");
    assertEquals(p.broken(), []);
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

Deno.test("about: a failed read of the extensions after leaving is still reported, and draws nothing", async () => {
  const node = fakeNode({ [STATUS]: SIGNED_IN }, [STATUS]);
  try {
    let fail: (error: Error) => void = () => {};
    const p = page(new Promise((_, reject) => (fail = reject)));
    p.draw();
    p.leave();
    node.release(STATUS);
    fail(new Error("no registry"));
    await p.after();
    assertEquals(p.bandcamp(), "Loading…");
    assertEquals(p.broken(), []);
    assertEquals(p.reports(), ["Error: no registry"]);
  } finally {
    node.restore();
  }
});

/* ------------------------------------------------------------ update, pure */

const loading = (): State => init("mdma-stage2", "0.67.1").state;

Deno.test("update: init asks Bandcamp and the extensions", () => {
  assertEquals(init("mdma-stage2", "0.67.1").effects, [{ type: "readBandcamp" }, { type: "readBroken" }]);
});

Deno.test("update: each answer sets its own line and starts nothing", () => {
  const steps: [Action, Partial<State>][] = [
    [{ type: "bandcampRead", status: { connected: false } }, { bandcamp: "Bandcamp is not running" }],
    [{ type: "bandcampFailed", error: { status: 0 } }, { bandcamp: "The node did not answer." }],
    [{ type: "brokenRead", lines: ["a: b"] }, { broken: ["a: b"] }],
  ];
  for (const [action, changed] of steps) {
    assertEquals(update(loading(), action), { state: { ...loading(), ...changed }, effects: [] });
  }
});

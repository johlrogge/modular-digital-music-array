/// <reference lib="deno.ns" />
// Deno.test's types; deno.json leaves deno.ns out so browser code can't use Deno
// A plugin page's frame (extensionsUi.js viewExtPage, #262 S5.8): a root drawing the head and the notes in
// the page's first host, and the plugin's own DOM in the second (host v1), on an in-memory page with a
// fake registry. Loading, ready, not running, unavailable, a view that throws, and the registry changing.
import { Browser, type El, install } from "./fakeBrowser.ts";
import { assertEquals, settle } from "./fakeNode.ts";

// deno-lint-ignore no-explicit-any
type Any = any;
const g = globalThis as Any;

const doc = new Browser();
install(doc);
const view = doc.el("section", { id: "view" });
doc.body.append(view, doc.el("div", { id: "overlays" }), doc.el("div", { id: "toast" }));
g.location = { hash: "#/ext/mdma-usb/drives" };

const core = await import("../static/js/core.js");
const { viewExtPage } = await import("../static/js/extensionsUi.js");
core.init();

const isEl = (n: unknown): n is El => n instanceof Object && "tag" in (n as object);

/** An extension with the page `drives`, in `state`, whose view is `page`. */
const ext = (state: string, page: unknown) => ({
  pkg: "mdma-usb",
  state,
  contributes: [{ slot: "page", id: "drives", title: "Drives" }],
  parts: { pages: { drives: page } },
});

/** A registry that is ready when the test says, holding `shown`, telling its subscribers when it changes. */
function registry(shown: unknown) {
  let ready: () => void = () => {};
  const subs = new Set<() => void>();
  const reg = {
    current: shown,
    ready: new Promise<void>((r) => (ready = r)),
    get: (_pkg: string) => reg.current,
    subscribe: (fn: () => void) => (subs.add(fn), () => subs.delete(fn)),
  };
  return { reg, open: ready, change: (next: unknown) => ((reg.current = next), subs.forEach((f) => f())) };
}

/** The plugin page at #/ext/mdma-usb/drives on `reg`: the frame's host, the plugin's host, and how to leave. */
function page(reg: Any) {
  view.replaceChildren();
  const stop = viewExtPage(view as unknown as HTMLElement, { pkg: "mdma-usb", id: "drives" }, {}, reg);
  doc.animate();
  const [frame, body] = view.children.filter(isEl);
  return { frame: frame!, body: body!, stop };
}

const seen = (p: { frame: El; body: El }) => ({
  back: p.frame.querySelector("a.back")?.textContent ?? null,
  title: p.frame.querySelector(".topbar h1")?.textContent ?? null,
  note: p.frame.querySelector(".empty")?.textContent ?? null,
  plugin: p.body.children.filter(isEl).map((e) => e.textContent),
});

/** A plugin view that draws a paragraph saying `text`. */
const drawing = (text: string) => (body: El) => {
  const p = doc.el("p");
  p.textContent = text;
  body.append(p);
};

Deno.test("loading, then ready: the head over the plugin's node, which is in the second host", async () => {
  const r = registry(ext("live", drawing("Sticks")));
  const p = page(r.reg);
  const loading = seen(p);
  r.open();
  await settle();
  doc.animate();
  assertEquals([loading, seen(p)], [
    { back: null, title: null, note: "Loading…", plugin: [] },
    { back: "Home", title: "Drives", note: null, plugin: ["Sticks"] },
  ]);
  p.stop();
});

Deno.test("not running: the head and its note, the plugin's host empty", async () => {
  const r = registry(ext("not_running", drawing("Sticks")));
  const p = page(r.reg);
  r.open();
  await settle();
  doc.animate();
  assertEquals(seen(p), { back: "Home", title: "Drives", note: "Not runningThis is installed, but the part of the node it needs is not running.", plugin: [] });
  p.stop();
});

Deno.test("unavailable: no such extension", async () => {
  const r = registry(null);
  const p = page(r.reg);
  r.open();
  await settle();
  doc.animate();
  assertEquals(seen(p), { back: "Home", title: "Unavailable", note: "This page is unavailableNothing on this node provides it.", plugin: [] });
  p.stop();
});

Deno.test("a view that throws after drawing: the plugin's host emptied, the note in the frame above it", async () => {
  const r = registry(ext("live", (body: El) => {
    drawing("Half")(body);
    throw new Error("drives broke");
  }));
  const p = page(r.reg);
  r.open();
  await settle();
  doc.animate();
  assertEquals(seen(p), { back: "Home", title: "Drives", note: "This page could not be showndrives broke", plugin: [] });
  p.stop();
});

Deno.test("the registry changing under the open page draws it again; leaving draws nothing and hears no more", async () => {
  const r = registry(ext("live", drawing("Sticks")));
  const p = page(r.reg);
  r.open();
  await settle();
  r.change(ext("not_running", drawing("Sticks")));
  doc.animate();
  const stopped = seen(p);
  p.stop();
  r.change(ext("live", drawing("Again")));
  doc.animate();
  assertEquals([stopped.note !== null, stopped.plugin, p.frame.children.length, p.body.children.length], [true, [], 0, 0]);
});

/// <reference lib="deno.ns" />
// Deno.test's types; deno.json leaves deno.ns out so browser code can't use Deno
// The pages' heads as roots (#262 S5.8, pageHead.ts): each page drawn by the router on an in-memory page,
// its head (the way back and the title, or the index's and Up next's own) drawn by an utsikt root in the
// page's first host, the body in its own, and nothing left drawn after the page is left. The node never
// answers: only the heads are looked at.
import { Browser, type El, install } from "./fakeBrowser.ts";
import { assertEquals, fakeNode, settle } from "./fakeNode.ts";
import { type HostElement, renderer } from "../static/js/ui/reconcile.ts";

// deno-lint-ignore no-explicit-any
type Any = any;
const g = globalThis as Any;

const doc = new Browser();
install(doc);
const view = doc.el("section", { id: "view" });
doc.body.append(view, doc.el("div", { id: "app", "data-node": "mdma-stage2", "data-version": "1.0.0" }), doc.el("div", { id: "overlays" }), doc.el("div", { id: "toast" }));
let hash = "#/settings";
g.location = { get hash() { return hash; }, set hash(h: string) { hash = h; }, hostname: "mdma-stage2.local", reload() {} };
g.fetch = () => new Promise(() => {});

const core = await import("../static/js/core.js");
const router = await import("../static/js/router.js");
const settings = await import("../static/js/settings.js");
const bin = await import("../static/js/bin.ts");
const manage = await import("../static/js/manage.ts");
const queue = await import("../static/js/queue.js");
const { headPart, settingsPage, fixedPart } = await import("../static/js/pageHead.ts");
const { mountPage } = await import("../static/js/pageRoots.ts");
core.init();
settings.init();
bin.init();
manage.init();
queue.init();

const isEl = (n: unknown): n is El => n instanceof Object && "tag" in (n as object);
const hosts = () => view.children.filter(isEl);

/** Shows `to` as the router does, and draws. */
function show(to: string): void {
  hash = to;
  router.renderRoute();
  doc.animate();
}

/** A sub page's head: where its back link goes and what it says, and the title. */
const head = (host: El) => ({
  back: [host.querySelector(".coll-bar a.back")?.getAttribute("href") ?? null, host.querySelector(".coll-bar a.back")?.textContent ?? null],
  title: host.querySelector(".topbar h1")?.textContent ?? null,
});

const SETTINGS = [
  ["speakers", "Speakers", "settings-wrap section"],
  ["key", "Key notation", "section"],
  ["theme", "Theme", "section"],
  ["add", "Add music", "settings-wrap"],
  ["bandcamp", "Bandcamp", "settings-wrap"],
  ["rekordbox", "Rekordbox", "settings-wrap"],
  ["updates", "Updates", "settings-wrap"],
  ["cli", "Command line", "settings-wrap"],
  ["about", "About", "settings-wrap"],
  ["advanced", "Advanced", "settings-wrap"],
] as const;

Deno.test("each settings page: its head in the first host, back to Settings, then its body in the settings' box", () => {
  const seen = SETTINGS.map(([id]) => {
    show("#/settings/" + id);
    const [top, body] = hosts();
    return [id, head(top!), body!.getAttribute("class"), body!.children.length > 0];
  });
  assertEquals(seen, SETTINGS.map(([id, title, cls]) => [id, { back: ["#/settings", "Settings"], title }, cls, true]));
});

Deno.test("leaving a settings page stops its head: nothing is left drawn in it", () => {
  show("#/settings/about");
  const top = hosts()[0]!;
  show("#/settings");
  assertEquals([top.children.length, view.querySelectorAll(".coll-bar").length], [0, 0]);
});

Deno.test("the settings index is a root: its title, a section per group and a link per page, the icon and the chevron", () => {
  show("#/settings");
  const sections = view.querySelectorAll(".section").map((s) => [
    s.querySelector(".section-head h2")!.textContent,
    s.querySelectorAll(".list a").map((a) => [a.getAttribute("href"), a.querySelector(".ttl")!.textContent, !!a.querySelector(".ico use"), !!a.querySelector(".chev use")]),
  ]);
  assertEquals([view.querySelector(".topbar h1")!.textContent, sections.map(([t]) => t), sections[0]![1]], [
    "Settings",
    ["Playback", "Library", "System"],
    [
      ["#/settings/speakers", "SpeakersWhere the music plays", true, true],
      ["#/settings/key", "Key notationMusical, Camelot or Open Key", true, true],
      ["#/settings/theme", "ThemeDark or light", true, true],
    ],
  ]);
});

Deno.test("the index as data: a group with no page shown is left out, a plugin's entry links to its page, a muted one says so", () => {
  const views = settings.indexView([
    ["Empty", [{ id: "soon", icon: "info", title: "Soon", sub: "Not built" }]],
    ["Plugins", [{ href: "#/ext/mdma-usb/drives", icon: "drive", title: "Drives", sub: "Sticks", muted: true }]],
  ]);
  const box = doc.el("div");
  renderer(box as unknown as HostElement, doc, () => {})(views);
  const links = box.querySelectorAll(".section .list a").map((a) => [a.getAttribute("href"), a.getAttribute("class")]);
  assertEquals([box.querySelectorAll(".section h2").map((h) => h.textContent), links], [["Plugins"], [["#/ext/mdma-usb/drives", "muted"]]]);
});

Deno.test("the Bin and Manage: back to the Library, their title; the Bin's title takes the focus when the page gives it", () => {
  show("#/bin");
  const binHead = hosts()[0]!;
  const heading = binHead.querySelector("[data-heading]")!;
  const binSeen = [head(binHead), heading.getAttribute("tabindex")];
  show("#/manage");
  assertEquals([binSeen, head(hosts()[0]!)], [[{ back: ["#/library", "Library"], title: "Bin" }, "-1"], { back: ["#/library", "Library"], title: "Manage" }]);
});

Deno.test("the Bin gives the focus to its head's title box when a row that had it went and nothing else has it", async () => {
  const PURGE = "DELETE /api/bin/p1";
  const node = fakeNode({
    "GET /api/bin/tracks": { status: 200, body: [] },
    "GET /api/bin": { status: 200, body: [{ id: "p1", name: "set", binned_at_ms: Date.now() - 60_000, entry_count: 4 }] },
    "GET /api/sources?fresh=1": { status: 200, body: [] },
    [PURGE]: { status: 200, body: { deleted: true } },
  }, [PURGE]);
  try {
    show("#/bin");
    await settle();
    doc.animate();
    const purge = () => view.querySelectorAll("button").find((b) => (b.getAttribute("aria-label") ?? b.textContent).includes("Purge “set”"))!;
    purge().focus();
    purge().click();
    doc.animate();
    doc.querySelectorAll("#overlays .confirm button").at(-1)!.click();
    await settle();
    doc.animate();
    purge().blur(); // a browser drops the focus of a button it disables
    node.answers["GET /api/bin"] = { status: 200, body: [] };
    node.release(PURGE);
    for (let i = 0; i < 3; i++) {
      await settle();
      doc.animate();
    }
    const box = hosts()[0]!.querySelector("[data-heading]");
    assertEquals([box !== null, doc.activeElement === box], [true, true]);
  } finally {
    node.restore();
  }
});

Deno.test("Up next's head is a root: the title and Clear, then the bar, Up next's box and Recently played's", () => {
  show("#/queue");
  const [top, , box, played] = hosts();
  assertEquals([top!.querySelector(".topbar h1")!.textContent, top!.querySelector(".topbar button")!.textContent, box!.getAttribute("class"), played!.getAttribute("class")], [
    "Up next",
    "Clear",
    "qview",
    "qhistory",
  ]);
});

Deno.test("headPart and settingsPage: the head's markup, as lists.js's pageHead drew it but the h1's tabindex; the body on its box, given the page's world", () => {
  const page = doc.el("div");
  doc.body.append(page);
  const world = { doc, frames: { next: (f: () => void) => f(), draw: (f: () => void) => f(), changed: () => {}, onChanged: () => () => {} } as Any, report: (e: unknown) => { throw e; } };
  const stopHead = mountPage(page as unknown as HostElement, [headPart({ href: "#/x", text: "X" }, "Title", world), fixedPart([], world)], doc);
  const settings = doc.el("div");
  doc.body.append(settings);
  const given: unknown[] = [];
  let stopped = 0;
  const stop = settingsPage(settings as unknown as HTMLElement, "Sub", (_host, w) => {
    given.push(Object.keys(w).sort());
    return () => stopped++;
  }, "section");
  doc.animate();
  const markup = [...page.children, ...settings.children].filter(isEl).map((h) => [h.getAttribute("class"), h.children.filter(isEl).map((e) => e.tag + "." + e.getAttribute("class"))]);
  stopHead();
  stop();
  assertEquals([markup, given, stopped, settings.querySelector(".topbar")], [
    [[null, ["div.coll-bar", "div.topbar"]], [null, []], [null, ["div.coll-bar", "div.topbar"]], ["section", []]],
    [["doc", "frames", "report"]],
    1,
    null,
  ]);
});

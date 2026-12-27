/// <reference lib="deno.ns" />
// Deno.test's types; deno.json leaves deno.ns out so browser code can't use Deno
// The hash router (router.js, out of core.js in #262 S5.8): the address picks the page drawn into #view,
// the nav item is marked current, and what the page held while shown (its cleanup, its onView
// subscriptions) is let go when the address changes. On an in-memory page.
import { Browser, type El, install } from "./fakeBrowser.ts";
import { assertEquals } from "./fakeNode.ts";

// deno-lint-ignore no-explicit-any
type Any = any;
const g = globalThis as Any;

const doc = new Browser();
install(doc);
const view = doc.el("section", { id: "view", class: "view on" });
const navHome = doc.el("a", { "data-nav": "home" });
const navLibrary = doc.el("a", { "data-nav": "library" });
doc.body.append(view, navHome, navLibrary);
let hash = "#/home";
g.location = { get hash() { return hash; }, set hash(h: string) { hash = h; } };

const core = await import("../static/js/core.js");
const router = await import("../static/js/router.js");

/** A heading saying `text`. */
const heading = (text: string): El => {
  const h = doc.el("h1");
  h.textContent = text;
  return h;
};

const log: string[] = [];
router.route("home", (root: El) => {
  root.append(heading("Home"));
  router.onView("tracks", () => log.push("home heard tracks"));
  return () => log.push("home left");
});
router.route("library/:tab?", (root: El, params: Record<string, string>, query: Record<string, string>) => {
  root.append(heading("Library " + (params.tab ?? "") + (query.focus ? " focus" : "")));
});
router.route("broken", (root: El) => {
  root.append(heading("Broken"));
  return () => {
    throw new Error("cleanup broke");
  };
});
router.routeFallback((root: El) => root.append(heading("Not found")), { nav: "home" });

const shown = (to: string): string => {
  hash = to;
  router.renderRoute();
  return view.querySelector("h1")!.textContent;
};
const current = () => [navHome, navLibrary].map((a) => a.getAttribute("aria-current"));

Deno.test("the address picks the page, with its params and query, and marks its nav item current", () => {
  assertEquals([shown("#/home"), current()], ["Home", ["page", null]]);
  assertEquals([shown("#/library/albums?focus"), current()], ["Library albums focus", [null, "page"]]);
  assertEquals([shown("#/nowhere"), current(), view.children.length], ["Not found", ["page", null], 1]);
});

Deno.test("leaving a page calls its cleanup and drops its onView subscriptions, and the view is emptied", () => {
  shown("#/library");
  log.splice(0);
  const idle = core.registrations().listeners;
  shown("#/home");
  const held = core.registrations().listeners;
  core.emit("tracks");
  shown("#/library");
  core.emit("tracks");
  assertEquals([held - idle, core.registrations().listeners - idle, log, view.children.length], [1, 0, ["home heard tracks", "home left"], 1]);
});

Deno.test("an onView subscription let go early by its page is not dropped twice", () => {
  shown("#/library");
  const idle = core.registrations().listeners;
  let heard = 0;
  router.route("early", (root: El) => {
    root.append(heading("Early"));
    const off = router.onView("marks", () => heard++);
    off();
  });
  shown("#/early");
  core.emit("marks");
  shown("#/library");
  assertEquals([heard, core.registrations().listeners - idle], [0, 0]);
});

Deno.test("a cleanup that throws is logged, and the next page is drawn all the same", () => {
  const errors: unknown[] = [];
  const realError = console.error;
  console.error = (...e: unknown[]) => void errors.push(e.map(String).join(" "));
  try {
    shown("#/broken");
    assertEquals([shown("#/home"), errors], ["Home", ["view cleanup failed Error: cleanup broke"]]);
  } finally {
    console.error = realError;
  }
});

Deno.test("the view's fade restarts on each page", () => {
  view.classList.remove("on");
  shown("#/library");
  assertEquals(view.classList.contains("on"), true);
});

// What the console decides about extensions: the address of their pages, what a page route shows,
// the settings slot merged into the Settings index, and the About lines for broken ones.
import { EXT_ROUTE, NOT_RUNNING, backFor, brokenLines, extHref, extRoute, iconOr, mergeSettings, mountPanels, pageChanged, pageOutcome, panelsAt, panelsChanged, rawRest, refreshAfterInstall, runView, settingsEntries } from "../static/js/extensionsLogic.js";
import { HOME_LINK, SETTINGS_LINK } from "../static/js/links.js";
import { lifetime } from "../static/js/poll.js";
import { match } from "../static/js/routeMatch.js";

function same(actual, expected) {
  const [a, e] = [JSON.stringify(actual), JSON.stringify(expected)];
  if (a !== e) throw new Error("expected " + e + ", got " + a);
}

const ext = (pkg, state, contributes, pages = {}) => ({ pkg, state, contributes, parts: { pages } });
const page = (id, title = "Title " + id) => ({ slot: "page", id, title });
const settings = (id, section, extra = {}) => ({ slot: "settings", section, id, icon: "usb", title: "S " + id, ...extra });

Deno.test("route: #/ext/<pkg>/<id> and its rest", () => {
  same(extRoute("#/ext/mdma-usb/drives"), { pkg: "mdma-usb", id: "drives", rest: "" });
  same(extRoute("#/ext/mdma-usb/drives/sda1"), { pkg: "mdma-usb", id: "drives", rest: "sda1" });
  same(extRoute("#/ext/mdma-usb/drives/sda1/files/x?q=1"), { pkg: "mdma-usb", id: "drives", rest: "sda1/files/x" });
  same(extRoute("#/ext/mdma-usb/drives/"), { pkg: "mdma-usb", id: "drives", rest: "" });
});

Deno.test("route: the rest is decoded part by part", () => {
  same(extRoute("#/ext/mdma-usb/drives/NO%20NAME/a").rest, "NO NAME/a");
});

Deno.test("route: anything that is not a plugin page does not match", () => {
  same(extRoute("#/ext"), null);
  same(extRoute("#/ext/mdma-usb"), null);
  same(extRoute("#/settings/updates"), null);
  same(extRoute("#/library/tracks"), null);
  same(extRoute(""), null);
});

Deno.test("route: the pattern is the one the router registers (no built-in route can take it)", () => {
  same(EXT_ROUTE, "ext/:pkg/:id/*rest");
  same(match(EXT_ROUTE.split("/"), ["home"]), null);
});

Deno.test("extHref: builds the address a route parses back", () => {
  same(extHref("mdma-usb", "drives"), "#/ext/mdma-usb/drives");
  same(extRoute(extHref("mdma-usb", "drives", "sda1/x")), { pkg: "mdma-usb", id: "drives", rest: "sda1/x" });
});

Deno.test("pageOutcome: a live extension with the view gives the page", () => {
  const view = () => {};
  const out = pageOutcome(ext("mdma-usb", "live", [page("drives", "Drives")], { drives: view }), "drives");
  same([out.kind, out.title, out.back], ["page", "Drives", { href: "#/home", text: "Home" }]);
  same(out.view === view, true);
});

Deno.test("pageOutcome: not running says so and has no view", () => {
  const out = pageOutcome(ext("mdma-usb", "not_running", [page("drives", "Drives")], { drives: () => {} }), "drives");
  same([out.kind, out.title, "view" in out], ["not_running", "Drives", false]);
});

Deno.test("pageOutcome: broken, unknown, no such page, or a module that gave no view is unavailable", () => {
  same(pageOutcome(ext("mdma-usb", "broken", [page("drives")], {}), "drives").kind, "unavailable");
  same(pageOutcome(null, "drives").kind, "unavailable");
  same(pageOutcome(ext("mdma-usb", "live", [page("drives")], { drives: () => {} }), "other").kind, "unavailable");
  same(pageOutcome(ext("mdma-usb", "live", [page("drives")], {}), "drives").kind, "unavailable");
  same(pageOutcome(ext("mdma-usb", "live", [page("drives")], { drives: "nope" }), "drives").kind, "unavailable");
  same(pageOutcome(ext("mdma-usb", "live", [{ slot: "nav", id: "drives", title: "x" }], { drives: () => {} }), "drives").kind, "unavailable"); // a nav entry is not a page
});

Deno.test("backFor: a page the extension lists in Settings goes back to Settings, any other to Home", () => {
  const e = ext("mdma-usb", "live", [page("a"), page("b"), settings("a", "system")]);
  same(backFor(e, "a"), { href: "#/settings", text: "Settings" });
  same(backFor(e, "b"), { href: "#/home", text: "Home" });
});

Deno.test("settingsEntries: live entries link to their page; not running ones say so, muted; broken ones are left out", () => {
  const exts = [
    ext("mdma-usb", "live", [page("a"), settings("a", "system", { sub: "Drives and imports" })]),
    ext("mdma-capture", "not_running", [page("c"), settings("c", "library", { sub: "Record" })]),
    ext("mdma-bad", "broken", [settings("x", "system")]),
  ];
  same(settingsEntries(exts), [
    { section: "Library", id: "c", icon: "usb", title: "S c", sub: NOT_RUNNING, href: "#/ext/mdma-capture/c", muted: true },
    { section: "System", id: "a", icon: "usb", title: "S a", sub: "Drives and imports", href: "#/ext/mdma-usb/a", muted: false },
  ]);
});

Deno.test("settingsEntries: ordered by package then id; a missing sub is empty", () => {
  const exts = [ext("mdma-b", "live", [settings("z", "system"), settings("a", "system")]), ext("mdma-a", "live", [settings("m", "system")])];
  same(settingsEntries(exts).map((e) => e.href), ["#/ext/mdma-a/m", "#/ext/mdma-b/a", "#/ext/mdma-b/z"]);
  same(settingsEntries(exts)[0].sub, "");
});

Deno.test("mergeSettings: entries go to the end of the section they name; built-in sections are untouched", () => {
  const sections = [
    ["Playback", [{ id: "speakers", view: 1 }]],
    ["Library", [{ id: "add", view: 1 }]],
    ["System", [{ id: "updates", view: 1 }, { id: "about", view: 1 }]],
  ];
  const before = JSON.stringify(sections);
  const merged = mergeSettings(sections, [ext("mdma-usb", "live", [settings("a", "system"), settings("b", "playback")])]);
  same(merged.map(([t, es]) => [t, es.map((e) => e.id)]), [
    ["Playback", ["speakers", "b"]],
    ["Library", ["add"]],
    ["System", ["updates", "about", "a"]],
  ]);
  same(JSON.stringify(sections), before);
  same(merged[2][1][2].href, "#/ext/mdma-usb/a");
});

Deno.test("mergeSettings: no extensions, or none with settings, changes nothing", () => {
  const sections = [["System", [{ id: "about" }]]];
  same(mergeSettings(sections, []), sections);
  same(mergeSettings(sections, [ext("mdma-usb", "live", [page("a")])]), sections);
});

Deno.test("back links are the shared constants", () => {
  same(HOME_LINK, { href: "#/home", text: "Home" });
  same(SETTINGS_LINK, { href: "#/settings", text: "Settings" });
  same(backFor(ext("mdma-usb", "live", [page("a")]), "a"), HOME_LINK);
  same(backFor(ext("mdma-usb", "live", [page("a"), settings("a", "system")]), "a"), SETTINGS_LINK);
});

Deno.test("rawRest: what follows the page id in the address, as typed (not decoded), without the query", () => {
  same(rawRest("#/ext/mdma-usb/drives"), "");
  same(rawRest("#/ext/mdma-usb/drives/sda1/NO%20NAME?x=1"), "sda1/NO%20NAME");
  same(rawRest("#/ext/mdma-usb/drives/"), "");
  same(rawRest("#/ext/mdma-usb/drives/a%2Fb"), "a%2Fb");
  same(rawRest("#/settings"), "");
});

Deno.test("iconOr: a name the sprite has, else the fallback", () => {
  const has = (n) => ["usb", "info"].includes(n);
  same(iconOr("usb", "info", has), "usb");
  same(iconOr("nope", "info", has), "info");
  same(iconOr(undefined, "info", has), "info");
  same(iconOr("", "info", has), "info");
});

Deno.test("pageChanged: another entry or another state redraws the page; the same does not", () => {
  const a = ext("mdma-usb", "live", [page("p")]);
  same(pageChanged(a, "live", a), false);
  same(pageChanged(a, "live", { ...a }), true); // reloaded: another object
  const was = a.state;
  a.state = "not_running"; // changed in place
  same(pageChanged(a, was, a), true);
  same(pageChanged(a, "not_running", null), true); // dropped
  same(pageChanged(null, undefined, null), false); // never there, still not
  same(pageChanged(null, undefined, a), true); // arrived
});

/** What runView is given: a body, a ctx, the lives, and what failed. */
function run(view) {
  const life = lifetime();
  const failed = [];
  const quiet = [];
  return { life, failed, quiet, start: () => runView(view, "body", { rest: "" }, life, (e) => failed.push(e.message)) };
}

const settle = async () => {
  for (let i = 0; i < 10; i++) await Promise.resolve();
};

Deno.test("runView: calls the view with body and ctx, and its cleanup runs when the life ends", async () => {
  const seen = [];
  const cleaned = [];
  const r = run((body, ctx) => (seen.push([body, ctx]), () => cleaned.push("c")));
  r.start();
  await settle();
  same(seen, [["body", { rest: "" }]]);
  same(cleaned, []);
  r.life.end();
  same(cleaned, ["c"]);
});

Deno.test("runView: a view that throws is reported, once, and nothing is kept", async () => {
  const r = run(() => {
    throw new Error("bad view");
  });
  r.start();
  await settle();
  same(r.failed, ["bad view"]);
  r.life.end();
  same(r.failed, ["bad view"]);
});

Deno.test("runView: a view that rejects is reported", async () => {
  const r = run(() => Promise.reject(new Error("late bad")));
  r.start();
  await settle();
  same(r.failed, ["late bad"]);
});

Deno.test("runView: a rejection after the page was left is not reported", async () => {
  let reject;
  const r = run(() => new Promise((_, rej) => (reject = rej)));
  r.start();
  r.life.end();
  reject(new Error("too late"));
  await settle();
  same(r.failed, []);
});

Deno.test("runView: a cleanup that throws is reported to the console and does not stop the other cleanups", async () => {
  const real = console.error;
  const reported = [];
  console.error = (...a) => reported.push(a.length);
  try {
    const ran = [];
    const r = run(() => () => {
      throw new Error("cleanup broke");
    });
    r.life.onEnd(() => ran.push("before"));
    r.start();
    await settle();
    r.life.onEnd(() => ran.push("after"));
    r.life.end();
    same(ran, ["before", "after"]);
    same(reported.length, 1);
    same(r.failed, []);
  } finally {
    console.error = real;
  }
});

Deno.test("runView: a cleanup that arrives after the page was left runs at once", async () => {
  let give;
  const cleaned = [];
  const r = run(() => new Promise((resolve) => (give = resolve)));
  r.start();
  r.life.end();
  give(() => cleaned.push("late"));
  await settle();
  same(cleaned, ["late"]);
});

Deno.test("runView: a view that returns nothing, or something that is no function, has no cleanup", async () => {
  for (const given of [undefined, 3, "x", {}]) {
    const r = run(() => given);
    r.start();
    await settle();
    r.life.end();
    same(r.failed, []);
  }
});

Deno.test("refreshAfterInstall: refreshes now and once more after the delay, and resolves with the first", async () => {
  const calls = [];
  const timers = [];
  const refresh = async () => calls.push("refresh");
  await refreshAfterInstall({ refresh, later: (fn, ms) => timers.push({ fn, ms }), delayMs: 6000 });
  same(calls, ["refresh"]);
  same(timers.map((t) => t.ms), [6000]);
  timers[0].fn();
  same(calls, ["refresh", "refresh"]);
});

Deno.test("refreshAfterInstall: a refresh that fails does not reject, nor stop the second", async () => {
  const timers = [];
  let n = 0;
  const refresh = async () => {
    n++;
    throw new Error("down");
  };
  await refreshAfterInstall({ refresh, later: (fn, ms) => timers.push({ fn, ms }) });
  same(timers.map((t) => t.ms), [6000]);
  timers[0].fn();
  await settle();
  same(n, 2);
});

// ---- the panel slot (ADR-049 section 3, E6) ---------------------------------------------------------

const panel = (id, mount = "recordings.top") => ({ slot: "panel", mount, id });
const withPanels = (pkg, state, contributes, panels) => ({ pkg, state, contributes, parts: { pages: {}, panels } });

Deno.test("panelsAt: one per live extension's panel contribution at the mount, by package then id", () => {
  const [a, b, c] = [() => {}, () => {}, () => {}];
  const exts = [
    withPanels("mdma-b", "live", [panel("z"), panel("a")], { z: c, a: b }),
    withPanels("mdma-a", "live", [panel("r")], { r: a }),
  ];
  const got = panelsAt(exts, "recordings.top");
  same(got.map((p) => p.key), ["mdma-a:r", "mdma-b:a", "mdma-b:z"]);
  same([got[0].fn === a, got[1].fn === b, got[2].fn === c], [true, true, true]);
});

Deno.test("panelsAt: not running and broken extensions, other mounts, other slots and missing functions give none", () => {
  const f = () => {};
  same(panelsAt([withPanels("mdma-a", "not_running", [panel("r")], { r: f })], "recordings.top"), []);
  same(panelsAt([withPanels("mdma-a", "broken", [panel("r")], { r: f })], "recordings.top"), []);
  same(panelsAt([withPanels("mdma-a", "live", [panel("r", "library.top")], { r: f })], "recordings.top"), []);
  same(panelsAt([withPanels("mdma-a", "live", [page("r")], { r: f })], "recordings.top"), []);
  same(panelsAt([withPanels("mdma-a", "live", [panel("r")], {})], "recordings.top"), []);
  same(panelsAt([withPanels("mdma-a", "live", [panel("r")], { r: "nope" })], "recordings.top"), []);
});

Deno.test("panelsChanged: same keys and functions are no change; another function, key or count is", () => {
  const f = () => {};
  const mk = (...pairs) => pairs.map(([key, fn]) => ({ key, fn }));
  same(panelsChanged(mk(["a:r", f]), mk(["a:r", f])), false);
  same(panelsChanged(mk(["a:r", f]), mk(["a:r", () => {}])), true);
  same(panelsChanged(mk(["a:r", f]), mk(["b:r", f])), true);
  same(panelsChanged(mk(["a:r", f]), []), true);
  same(panelsChanged([], []), false);
});

/** A container and a slot made of plain objects, and a world to drive the registry by hand. */
function panelWorld(exts) {
  const w = {
    exts,
    listeners: [],
    container: { kids: [], replaceChildren() { this.kids = []; }, appendChild(k) { this.kids.push(k); } },
    seen: [],
    failed: [],
    life: lifetime(),
  };
  w.mount = (ctx = { recordingEnded: () => {} }) =>
    mountPanels({
      mount: "recordings.top",
      exts: () => w.exts,
      subscribe: (fn) => (w.listeners.push(fn), () => (w.listeners = w.listeners.filter((l) => l !== fn))),
      container: w.container,
      makeSlot: (key) => ({ key, replaceChildren() { this.emptied = true; } }),
      lifetime,
      ctx,
      life: w.life,
      onFail: (p, e) => w.failed.push([p.key, e.message]),
    });
  w.change = (exts) => {
    w.exts = exts;
    for (const fn of [...w.listeners]) fn();
  };
  return w;
}

Deno.test("mountPanels: mounts each panel into its own slot with the page's ctx and its own life", () => {
  const got = [];
  const ended = () => {};
  const w = panelWorld([withPanels("mdma-a", "live", [panel("r")], { r: (el, ctx) => (got.push([el.key, ctx.recordingEnded === ended, ctx.life.gone]), () => got.push("cleaned")) })]);
  w.mount({ recordingEnded: ended });
  same(w.container.kids.map((k) => k.key), ["mdma-a:r"]);
  same(got, [["mdma-a:r", true, false]]);
});

Deno.test("mountPanels: nothing is mounted until an extension is live, and then it is, without a redraw by hand", () => {
  const w = panelWorld([]);
  w.mount();
  same(w.container.kids.length, 0);
  w.change([withPanels("mdma-a", "live", [panel("r")], { r: () => {} })]);
  same(w.container.kids.map((k) => k.key), ["mdma-a:r"]);
});

Deno.test("mountPanels: a registry change that changes no panel redraws nothing", () => {
  const f = () => {};
  const ext1 = withPanels("mdma-a", "live", [panel("r")], { r: f });
  let mounts = 0;
  const w = panelWorld([{ ...ext1, parts: { pages: {}, panels: { r: () => void mounts++ } } }]);
  w.mount();
  w.change(w.exts);
  same(mounts, 1);
});

Deno.test("mountPanels: a panel that stops being live is cleaned up and removed; one that is reloaded is mounted again", async () => {
  const log = [];
  const mk = (name, state = "live") => withPanels("mdma-a", state, [panel("r")], { r: () => (log.push("mount " + name), () => log.push("clean " + name)) });
  const w = panelWorld([mk("one")]);
  w.mount();
  await settle(); // a view's cleanup arrives once it has returned
  w.change([mk("two")]);
  await settle();
  same(log, ["mount one", "clean one", "mount two"]);
  w.change([mk("two", "not_running")]);
  same(log.slice(3), ["clean two"]);
  same(w.container.kids.length, 0);
});

Deno.test("mountPanels: leaving the page cleans every panel and stops listening", async () => {
  const log = [];
  const w = panelWorld([withPanels("mdma-a", "live", [panel("r")], { r: () => () => log.push("clean") })]);
  w.mount();
  await settle();
  w.life.end();
  same(log, ["clean"]);
  same(w.listeners.length, 0);
});

Deno.test("mountPanels: a panel that throws or rejects is isolated: its slot is emptied, the others still mount", async () => {
  const real = console.error;
  console.error = () => {};
  try {
    const got = [];
    const w = panelWorld([
      withPanels("mdma-a", "live", [panel("x"), panel("y")], {
        x: () => {
          throw new Error("boom");
        },
        y: () => Promise.reject(new Error("late")),
      }),
      withPanels("mdma-b", "live", [panel("ok")], { ok: (el) => void got.push(el.key) }),
    ]);
    w.mount();
    await settle();
    same(got, ["mdma-b:ok"]);
    same(w.failed, [["mdma-a:x", "boom"], ["mdma-a:y", "late"]]);
    same(w.container.kids.filter((k) => k.emptied).map((k) => k.key), ["mdma-a:x", "mdma-a:y"]);
  } finally {
    console.error = real;
  }
});

Deno.test("brokenLines: one line per broken extension, with its problem", () => {
  same(
    brokenLines([
      { ...ext("mdma-usb", "broken", []), problem: "needs a newer console" },
      ext("mdma-capture", "live", []),
      ext("mdma-x", "broken", []),
    ]),
    ["mdma-usb's console part is not available: needs a newer console", "mdma-x's console part is not available"],
  );
});

/// <reference lib="deno.ns" />
// Deno.test's types; deno.json leaves deno.ns out so browser code can't use Deno
// The plugins' nav entries as utsikt roots (navUi.ts, #262 S5.7): the rail's anchors, Home's "On this node"
// group, the Home tab's dot and the live region, on an in-memory page whose draws run when the test says.
// The registry, the address and the timers are faked; each plugin's poller asks its status when poked.
import { Browser, type El } from "./fakeBrowser.ts";
import { assertEquals } from "./fakeNode.ts";
import { handFrames } from "./handFrames.ts";
import { homeDotMark, homeGroup, liveRegion, railEntries, startNav, type World } from "../static/js/navUi.ts";
import type { HostElement } from "../static/js/ui/reconcile.ts";

// deno-lint-ignore no-explicit-any
type Any = any;

/** What a fake plugin's nav part answers, and what its action was asked. */
interface Plugin {
  status: unknown;
  acted: [string, string][];
  /** The action's answer, settled by the test. */
  settle: (() => void) | null;
}

/** A poller as the host's: `poke` asks the status at once while started. */
function poller(o: Any) {
  const p = {
    live: false,
    start: () => void (p.live = true),
    poke: () => {
      if (p.live) void Promise.resolve().then(o.fetch).then(o.onResult, o.onError);
    },
    stop: () => void (p.live = false),
  };
  return p;
}

const flush = async () => {
  for (let i = 0; i < 10; i++) await Promise.resolve();
};

/** The nav on a fake page, with `exts` installed and the address at `at`. */
function rig(at = "#/home") {
  const doc = new Browser();
  const draws: (() => void)[] = [];
  const timers: { ms: number; then: () => void; cancelled: boolean }[] = [];
  let hash = at;
  let list: Any[] = [];
  const registryHeard = new Set<() => void>();
  const moved = new Set<() => void>();
  const pollers: ReturnType<typeof poller>[] = [];
  const toasts: string[] = [];
  const plugins = new Map<string, Plugin>();
  const world: World = {
    doc,
    frames: handFrames(doc, (d) => draws.push(d)),
    report: (e) => {
      throw e;
    },
    registry: () => ({ list: () => list }),
    onRegistry: (fn) => (registryHeard.add(fn), () => void registryHeard.delete(fn)),
    hash: () => hash,
    moved: (fn) => (moved.add(fn), () => void moved.delete(fn)),
    later: (ms, then) => {
      const timer = { ms, then, cancelled: false };
      timers.push(timer);
      return () => void (timer.cancelled = true);
    },
    icons: (name) => name === "usb" || name === "eject",
  };
  const draw = () => {
    while (draws.length) draws.splice(0).forEach((d) => d());
    doc.animate();
  };
  /** An extension `pkg` with one nav entry `id`, placed after `after`; `state` "not_running" has no part. */
  const ext = (pkg: string, id: string, after: string, state: "live" | "not_running" = "live") => {
    const plugin: Plugin = { status: { activity: "idle" }, acted: [], settle: null };
    plugins.set(pkg + "/" + id, plugin);
    const part = {
      status: () => Promise.resolve(plugin.status),
      action: (actionId: string, key: string) => {
        plugin.acted.push([actionId, key]);
        return new Promise<void>((resolve) => void (plugin.settle = resolve));
      },
    };
    const host = {
      createPoller: (o: Any) => {
        const p = poller(o);
        pollers.push(p);
        return p;
      },
      toast: (t: string) => void toasts.push(t),
      failure: (what: string, e: Error) => "Couldn't " + what + ": " + e.message,
    };
    return {
      pkg,
      state,
      contributes: [{ slot: "nav", id, after, icon: "usb", title: id === "drives" ? "Drives" : "Share" }],
      parts: state === "live" ? { nav: { [id]: part } } : {},
      host,
    };
  };
  const nav = startNav(world);
  const page = {
    doc,
    nav,
    world,
    timers,
    toasts,
    plugins,
    pollers,
    draw,
    /** Installs `exts` in place of what was there, as the registry tells. */
    install: async (exts: Any[]) => {
      list = exts;
      registryHeard.forEach((fn) => fn());
      await flush();
      draw();
    },
    /** Every live entry asks its status now (as at its interval). */
    poll: async () => {
      pollers.forEach((p) => p.poke());
      await flush();
      draw();
    },
    go: (to: string) => {
      hash = to;
      moved.forEach((fn) => fn());
      draw();
    },
    /** Runs the timers that are due (the announcer's wait). */
    tick: () => {
      timers.splice(0).filter((t) => !t.cancelled).forEach((t) => t.then());
      draw();
    },
    ext,
    heard: () => [registryHeard.size, moved.size],
  };
  return page;
}

const host = (doc: Browser, tag = "div") => {
  const el = doc.el(tag);
  doc.body.append(el);
  return el;
};
const as = (el: El) => el as unknown as HostElement;
const els = (el: El) => el.children.filter((n): n is El => typeof (n as El).tag === "string");
/** Each entry's title, and its lines' texts. */
const entries = (el: El) => el.querySelectorAll(".nav-ext").map((e) => [e.querySelector(".nav-title")!.textContent, e.querySelectorAll(".nav-text").map((t) => t.textContent)]);

Deno.test("an extension added shows its entry after its anchor in the rail and in Home's group; dropped, it goes and stops polling", async () => {
  const p = rig();
  const recordings = host(p.doc);
  const settings = host(p.doc);
  const group = host(p.doc);
  const stops = [railEntries(as(recordings), p.nav, p.world, "recordings"), railEntries(as(settings), p.nav, p.world, "settings"), homeGroup(as(group), p.nav, p.world)];
  p.draw();
  // Nothing installed: the anchors are empty (the CSS's :empty), and Home has no group.
  assertEquals([recordings.children.length, settings.children.length, group.children.length], [0, 0, 0]);
  const usb = p.ext("mdma-usb", "drives", "recordings");
  p.plugins.get("mdma-usb/drives")!.status = { activity: "ok", lines: [{ key: "a", text: "MUSIC", activity: "ok" }] };
  await p.install([usb]);
  assertEquals(entries(recordings), [["Drives", ["MUSIC"]]]);
  assertEquals(settings.children.length, 0);
  const link = recordings.querySelector("a.nav-link")!;
  assertEquals([link.getAttribute("href"), link.querySelector("use")!.getAttribute("href")], ["#/ext/mdma-usb/drives", "#i-usb"]);
  // The link is named by its title and described by the summary beside it, which a reader hears only so.
  const title = link.querySelector(".nav-title")!;
  const desc = recordings.querySelector("#" + link.getAttribute("aria-describedby"))!;
  assertEquals([link.getAttribute("aria-labelledby") === title.getAttribute("id"), desc.textContent, desc.getAttribute("aria-hidden"), desc.getAttribute("class")], [true, "Drives: connected MUSIC", "true", "vh"]);
  const section = els(group)[0]!;
  assertEquals([section.tag, section.getAttribute("class"), section.querySelector("h2")!.textContent, section.getAttribute("aria-labelledby") === section.querySelector("h2")!.getAttribute("id")], ["section", "nav-group phone-only", "On this node", true]);
  assertEquals(entries(group), [["Drives", ["MUSIC"]]]);
  // The rail's and Home's copies have ids of their own.
  assertEquals(group.querySelector("a.nav-link")!.getAttribute("aria-labelledby") !== link.getAttribute("aria-labelledby"), true);
  // A second extension, placed before Settings; the first entry's nodes stay.
  const share = p.ext("mdma-share", "share", "nowhere");
  await p.install([usb, share]);
  assertEquals([entries(recordings), entries(settings), recordings.querySelector("a.nav-link") === link], [[["Drives", ["MUSIC"]]], [["Share", []]], true]);
  assertEquals(entries(group).map((e) => e[0]), ["Share", "Drives"]);
  // Dropped: its entry goes, its poller stops, and the group goes when it was the last.
  const usbPollers = p.pollers.slice(0, 1);
  await p.install([share]);
  assertEquals([recordings.children.length, entries(settings), usbPollers.map((x) => x.live)], [0, [["Share", []]], [false]]);
  await p.install([]);
  assertEquals([settings.children.length, group.children.length], [0, 0]);
  stops.forEach((s) => s());
  p.nav.stop();
});

Deno.test("polled activity and progress: the entry's and each line's indicator, by shape; a not running entry says so, muted", async () => {
  const p = rig();
  const rail = host(p.doc);
  const stop = railEntries(as(rail), p.nav, p.world, "recordings");
  const usb = p.ext("mdma-usb", "drives", "recordings");
  const plugin = p.plugins.get("mdma-usb/drives")!;
  plugin.status = { activity: "busy", progress: 0.4, lines: [{ key: "a", text: "MUSIC", detail: "Copying", activity: "busy", progress: 0.25 }, { key: "b", text: "NO NAME", activity: "busy" }] };
  await p.install([usb]);
  const ext = () => rail.querySelector(".nav-ext")!;
  const head = () => ext().querySelector(".nav-head .nav-ind")!;
  const lineInds = () => ext().querySelectorAll(".nav-line .nav-ind").map((i) => [i.getAttribute("class"), i.getAttribute("data-a"), i.style.getPropertyValue("--p"), i.getAttribute("data-indeterminate")]);
  assertEquals([ext().getAttribute("data-activity"), ext().getAttribute("data-state")], ["busy", "live"]);
  assertEquals([head().getAttribute("class"), head().getAttribute("aria-hidden"), head().style.getPropertyValue("--p")], ["nav-ind", "true", "40%"]);
  assertEquals(lineInds(), [["nav-ind sm", "busy", "25%", null], ["nav-ind sm", "busy", "", ""]]);
  assertEquals(ext().querySelectorAll(".nav-detail").map((d) => d.textContent), ["Copying"]);
  // The next poll: done. An idle entry has no indicator in its head.
  plugin.status = { activity: "ok", lines: [{ key: "a", text: "MUSIC", activity: "ok" }] };
  await p.poll();
  assertEquals([ext().getAttribute("data-activity"), head().getAttribute("data-a"), head().style.getPropertyValue("--p"), lineInds()], ["ok", "ok", "", [["nav-ind sm", "ok", "", null]]]);
  plugin.status = { activity: "idle", lines: [], empty: "No drives" };
  await p.poll();
  assertEquals([ext().querySelector(".nav-head .nav-ind"), entries(rail), ext().querySelector(".nav-line")!.getAttribute("class")], [null, [["Drives", ["No drives"]]], "nav-line muted"]);
  // Five lines: four drawn, then "+1 more".
  plugin.status = { activity: "ok", lines: ["1", "2", "3", "4", "5"].map((t) => ({ text: t, activity: "ok" })) };
  await p.poll();
  assertEquals(entries(rail), [["Drives", ["1", "2", "3", "4", "+1 more"]]]);
  // Not running: no part, no poll, "Not running" muted without an indicator.
  await p.install([p.ext("mdma-usb", "drives", "recordings", "not_running")]);
  assertEquals([ext().getAttribute("data-state"), entries(rail), ext().querySelectorAll(".nav-ind").length, ext().querySelector(".nav-line")!.getAttribute("class")], ["not_running", [["Drives", ["Not running"]]], 0, "nav-line muted"]);
  stop();
  p.nav.stop();
});

Deno.test("focus stays on an entry's line button and on its link across a poll that changes them", async () => {
  const p = rig();
  const rail = host(p.doc);
  const stop = railEntries(as(rail), p.nav, p.world, "recordings");
  const usb = p.ext("mdma-usb", "drives", "recordings");
  const plugin = p.plugins.get("mdma-usb/drives")!;
  const eject = (key: string, text: string, activity = "ok") => ({ key, text, activity, action: { id: "eject", icon: "eject", label: "Eject " + text } });
  plugin.status = { activity: "ok", lines: [eject("a", "MUSIC"), eject("b", "NO NAME")] };
  await p.install([usb]);
  const buttons = () => rail.querySelectorAll("button.nav-act");
  const second = buttons()[1]!;
  second.focus();
  plugin.status = { activity: "busy", lines: [eject("a", "MUSIC", "busy"), eject("b", "NO NAME", "busy")] };
  await p.poll();
  assertEquals([p.doc.activeElement === second, buttons()[1] === second, rail.querySelector(".nav-ext")!.getAttribute("data-activity")], [true, true, "busy"]);
  // A line that comes first: the focused button follows its line's key.
  plugin.status = { activity: "ok", lines: [eject("c", "NEW"), eject("a", "MUSIC"), eject("b", "NO NAME")] };
  await p.poll();
  assertEquals([p.doc.activeElement === second, buttons().indexOf(second), second.getAttribute("aria-label")], [true, 2, "Eject NO NAME"]);
  const link = rail.querySelector("a.nav-link")!;
  link.focus();
  plugin.status = { activity: "attention", lines: [eject("a", "MUSIC", "attention")] };
  await p.poll();
  assertEquals([p.doc.activeElement === link, rail.querySelector("a.nav-link") === link], [true, true]);
  stop();
  p.nav.stop();
});

Deno.test("a focused line button whose line goes: the focus moves to the next line's button, else the one before, else the entry's link", async () => {
  const p = rig();
  const rail = host(p.doc);
  const stop = railEntries(as(rail), p.nav, p.world, "recordings");
  const usb = p.ext("mdma-usb", "drives", "recordings");
  const plugin = p.plugins.get("mdma-usb/drives")!;
  const eject = (key: string) => ({ key, text: key, activity: "ok", action: { id: "eject", icon: "eject", label: "Eject " + key } });
  const lines = (...keys: string[]) => void (plugin.status = { activity: "ok", lines: keys.map(eject) });
  const focused = () => (p.doc.activeElement as El | null)?.getAttribute("aria-label") ?? (p.doc.activeElement as El | null)?.getAttribute("class");
  lines("A", "B", "C");
  await p.install([usb]);
  rail.querySelectorAll("button.nav-act")[1]!.focus();
  lines("A", "C");
  await p.poll();
  assertEquals(focused(), "Eject C");
  lines("A");
  await p.poll();
  assertEquals(focused(), "Eject A");
  lines();
  await p.poll();
  assertEquals([focused(), p.doc.activeElement === rail.querySelector("a.nav-link")], ["nav-link", true]);
  stop();
  p.nav.stop();
});

Deno.test("a line's button runs the plugin's action, busy until it settles, and asks the status again after", async () => {
  const p = rig();
  const rail = host(p.doc);
  const stop = railEntries(as(rail), p.nav, p.world, "recordings");
  const usb = p.ext("mdma-usb", "drives", "recordings");
  const plugin = p.plugins.get("mdma-usb/drives")!;
  plugin.status = { activity: "ok", lines: [{ key: "a", text: "MUSIC", activity: "ok", action: { id: "eject", icon: "nope", label: "Eject MUSIC" } }] };
  await p.install([usb]);
  const button = () => rail.querySelector("button.nav-act")!;
  assertEquals([button().getAttribute("type"), button().getAttribute("aria-label"), button().getAttribute("title"), button().getAttribute("aria-disabled"), button().querySelector("use")!.getAttribute("href")], ["button", "Eject MUSIC", "Eject MUSIC", null, "#i-info"]);
  button().click();
  await flush();
  p.draw();
  assertEquals([plugin.acted, button().getAttribute("aria-disabled")], [[["eject", "a"]], "true"]);
  // A second press while it runs asks nothing.
  button().click();
  await flush();
  assertEquals(plugin.acted.length, 1);
  plugin.status = { activity: "ok", lines: [] };
  plugin.settle!();
  await flush();
  p.draw();
  assertEquals([rail.querySelectorAll("button.nav-act").length, entries(rail)], [0, [["Drives", []]]]);
  stop();
  p.nav.stop();
});

Deno.test("the Home tab's dot: shown while an entry is busy, waiting or needs attention, and the tab's name says so", async () => {
  const p = rig();
  const tab = p.doc.el("a", { href: "#/home" });
  tab.append("Home");
  const mark = p.doc.el("span");
  tab.append(mark);
  p.doc.body.append(tab);
  const stop = homeDotMark(as(mark), p.nav, p.world);
  p.draw();
  const usb = p.ext("mdma-usb", "drives", "recordings");
  const plugin = p.plugins.get("mdma-usb/drives")!;
  plugin.status = { activity: "ok" };
  await p.install([usb]);
  assertEquals([mark.children.length, tab.textContent], [0, "Home"]);
  plugin.status = { activity: "busy" };
  await p.poll();
  const dot = els(mark);
  assertEquals([dot.map((e) => [e.getAttribute("class"), e.getAttribute("aria-hidden")]), tab.textContent], [[["nav-dot", "true"], ["vh", null]], "Home, activity"]);
  plugin.status = { activity: "waiting" };
  await p.poll();
  assertEquals([els(mark)[0] === dot[0], tab.textContent], [true, "Home, activity"]);
  plugin.status = { activity: "ok" };
  await p.poll();
  assertEquals([mark.children.length, tab.textContent], [0, "Home"]);
  stop();
  p.nav.stop();
});

Deno.test("the announcer says a change of activity: it clears the region, then sets the words after a wait; a newer change replaces them", async () => {
  const p = rig();
  const live = host(p.doc);
  const stop = liveRegion(as(live), p.nav, p.world);
  const usb = p.ext("mdma-usb", "drives", "recordings");
  const plugin = p.plugins.get("mdma-usb/drives")!;
  plugin.status = { activity: "ok" };
  await p.install([usb]);
  // The first status is not news.
  const waits = () => p.timers.filter((t) => !t.cancelled).map((t) => t.ms);
  assertEquals([live.textContent, waits()], ["", []]);
  plugin.status = { activity: "busy" };
  await p.poll();
  assertEquals([live.textContent, waits()], ["", [50]]);
  p.tick();
  assertEquals(live.textContent, "Drives: busy");
  plugin.status = { activity: "ok" };
  await p.poll();
  assertEquals(live.textContent, "");
  plugin.status = { activity: "attention" };
  await p.poll();
  p.tick();
  assertEquals(live.textContent, "Drives: needs attention");
  stop();
  p.nav.stop();
});

Deno.test("the current entry follows the address: aria-current on its link in the rail and in Home's group", async () => {
  const p = rig("#/ext/mdma-usb/drives");
  const rail = host(p.doc);
  const group = host(p.doc);
  const stops = [railEntries(as(rail), p.nav, p.world, "recordings"), homeGroup(as(group), p.nav, p.world)];
  await p.install([p.ext("mdma-usb", "drives", "recordings")]);
  const current = () => [rail, group].map((el) => el.querySelector("a.nav-link")!.getAttribute("aria-current"));
  const link = rail.querySelector("a.nav-link")!;
  assertEquals(current(), ["page", "page"]);
  p.go("#/library/tracks");
  assertEquals(current(), [null, null]);
  p.go("#/ext/mdma-usb/drives/sub/page");
  assertEquals([current(), rail.querySelector("a.nav-link") === link], [["page", "page"], true]);
  stops.forEach((s) => s());
  p.nav.stop();
});

Deno.test("a stopped root draws nothing more, and a stopped nav lets go of the registry, the address and the polls", async () => {
  const p = rig();
  const rail = host(p.doc);
  const stop = railEntries(as(rail), p.nav, p.world, "recordings");
  await p.install([p.ext("mdma-usb", "drives", "recordings")]);
  assertEquals(entries(rail).length, 1);
  stop();
  assertEquals(rail.children.length, 0);
  await p.poll();
  assertEquals(rail.children.length, 0);
  p.nav.stop();
  assertEquals([p.heard(), p.pollers.map((x) => x.live)], [[0, 0], [false]]);
});

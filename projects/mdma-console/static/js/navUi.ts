// The nav slot on the page (ADR-049 section 3.1), on utsikt (ADR-073, #262 S5.7): the plugins' menu
// entries in the desktop rail's anchors, the "On this node" group on Home, the dot on the Home tab and the
// live region, each a root. What is decided is in navLogic.js (checking, words, announcements, the dot,
// placement, the polling of one entry, the announcer's update); `startNav` follows the registry, polls
// each entry and tells the roots, which draw what it has. utsikt keeps a node, and the focus on it, by
// its key across a poll. Importing this does nothing: app.js calls init().
import type { Step } from "./ui/app.js";
import type { HostElement } from "./ui/reconcile.js";
import { type View, viewsOf } from "./ui/view.js";
import { pageFrames } from "./pageFrames.js";
import { mountRoot, type Part, type RootWorld } from "./pageRoots.js";
import { $, $$, reportFault } from "./core.js";
import { extensions, onExtensionsChange, setNavRefresher } from "./extensionsUi.js";
import { extRoute, iconOr } from "./extensionsLogic.js";
import { glyph } from "./listViews.js";
import {
  type Announcer,
  type AnnouncerAction,
  type AnnouncerEffect,
  announcer,
  createNavEntry,
  entriesAfter,
  entryView,
  HOME_DOT_TEXT,
  homeDot,
  type NavInfo,
  type NavModel,
  navEntries,
  reconcile,
  refreshNavOf,
  SILENT,
} from "./navLogic.js";

/** One entry as drawn (navLogic.js entryView), its icons the sprite has. */
export type Entry = ReturnType<typeof entryView>;

/** What the nav needs from around it, so that tests can supply it. */
export interface World extends RootWorld {
  /** The extensions' registry (extensionsUi.js), null before it is made. */
  readonly registry: () => { readonly list: () => readonly unknown[] } | null;
  /** Hears the registry change until the function it returns is called. */
  readonly onRegistry: (heard: () => void) => () => void;
  /** The address now (location.hash). */
  readonly hash: () => string;
  /** Hears the address change (window's hashchange). */
  readonly moved: (heard: () => void) => () => void;
  /** Calls `then` once `ms` have passed, unless the function it returns is called first (setTimeout). */
  readonly later: (ms: number, then: () => void) => () => void;
  /** Whether the icon sprite has `name`: a plugin's unknown icon is drawn as "info". */
  readonly icons: (name: string) => boolean;
}

/** The entries as they are, and how to hear them change; the roots draw from it. */
export interface Nav {
  /** The entries after menu anchor `anchor`, or all of them (Home's group), in order. */
  readonly entries: (anchor: string | null) => Entry[];
  /** Whether the Home tab shows its dot. */
  readonly dot: () => boolean;
  /** Hears any change of an entry, or of the address, until the function it returns is called. */
  readonly changed: (heard: () => void) => () => void;
  /** Hears what the live region is to say, until the function it returns is called. */
  readonly said: (heard: (text: string) => void) => () => void;
  /** Runs line `key`'s action `actionId` of entry `id` ("pkg/id"). */
  readonly act: (id: string, actionId: string, key: string, label: string) => void;
  /** Asks the entries of extension `pkg` to poll now (host.refreshNav). */
  readonly refreshOf: (pkg: string) => void;
  /** Stops every poll and lets go of the registry and the address. */
  readonly stop: () => void;
}

type Item = { info: NavInfo; entry: ReturnType<typeof createNavEntry> | null; model: NavModel | null };

const keyOf = (i: { pkg: string; id: string }) => i.pkg + "/" + i.id;

/** Follows the registry: new entries are made and polled at once, ones that went or changed are stopped. */
export function startNav(world: World): Nav {
  const items = new Map<string, Item>();
  let infos: NavInfo[] = [];
  const heard = new Set<() => void>();
  const speakers = new Set<(text: string) => void>();
  const tell = () => [...heard].forEach((h) => h());
  const isCurrent = (info: NavInfo) => {
    const r = extRoute(world.hash());
    return !!r && r.pkg === info.pkg && r.id === info.id;
  };
  const icon = (name: string) => iconOr(name, "info", world.icons);
  const viewOf = (item: Item): Entry => {
    const v = entryView(item.info, item.model, { notRunning: item.info.state === "not_running", current: isCurrent(item.info) });
    return { ...v, icon: icon(v.icon), lines: v.lines.map((l) => (l.action ? { ...l, action: { ...l.action, icon: icon(l.action.icon) } } : l)) };
  };

  function sync() {
    const reg = world.registry();
    infos = reg ? navEntries([...reg.list()]) : [];
    const { create, dispose } = reconcile(items, infos);
    for (const key of dispose) {
      items.get(key)?.entry?.stop();
      items.delete(key);
    }
    for (const info of create) {
      const key = keyOf(info);
      const item: Item = { info, entry: null, model: null };
      if (info.state === "live" && info.part && info.host) {
        item.entry = createNavEntry({
          info,
          host: info.host,
          onChange: (model, said) => {
            if (items.get(key) !== item) return;
            item.model = model;
            if (said) [...speakers].forEach((s) => s(said));
            tell();
          },
          setTimer: (fn, ms) => world.later(ms, fn),
          clearTimer: (cancel) => (cancel as () => void)(),
        });
      }
      items.set(key, item);
      item.entry?.start(); // the host's poller pauses with a hidden page and ends with the extension
    }
    for (const info of infos) {
      const item = items.get(keyOf(info));
      if (item) item.info = info;
    }
    tell();
  }

  const offRegistry = world.onRegistry(sync);
  const offMoved = world.moved(tell); // the current entry is marked
  sync();
  return {
    entries: (anchor) => (anchor === null ? infos : entriesAfter(infos, anchor)).map((info) => viewOf(items.get(keyOf(info))!)),
    dot: () => homeDot([...items.values()].flatMap((i) => (i.model && i.model.status ? [i.model.status.activity] : []))),
    changed: (h) => (heard.add(h), () => void heard.delete(h)),
    said: (s) => (speakers.add(s), () => void speakers.delete(s)),
    act: (id, actionId, key, label) => void items.get(id)?.entry?.act(actionId, key, label),
    refreshOf: (pkg) => refreshNavOf(items, pkg),
    stop: () => {
      offRegistry();
      offMoved();
      for (const item of items.values()) item.entry?.stop();
      items.clear();
      heard.clear();
      speakers.clear();
    },
  };
}

/** What an entries root hears: the entries as they are now, and a line button's press. */
export type Action =
  | { readonly type: "entries"; readonly entries: readonly Entry[] }
  | { readonly type: "act"; readonly id: string; readonly action: string; readonly key: string; readonly label: string };

type Act = Extract<Action, { type: "act" }>;

export function update(entries: readonly Entry[], a: Action): Step<readonly Entry[], Act> {
  return a.type === "entries" ? { state: a.entries, effects: [] } : { state: entries, effects: [a] };
}

const v = viewsOf<Action>();

/** An entry's, or a line's, activity indicator: its own shape per state (the glyphs are CSS). */
function indicator(activity: string, progress: number | undefined, size: "" | "sm"): View<Action> {
  const busy = activity === "busy";
  return v("span", {
    class: size ? "nav-ind " + size : "nav-ind",
    "data-a": activity,
    "aria-hidden": "true",
    style: busy && progress !== undefined ? { "--p": Math.round(progress * 100) + "%" } : undefined,
    ...(busy && progress === undefined ? { "data-indeterminate": "" } : {}),
  });
}

/** A line of text under the entry's head, muted when the entry is not running or the line only tells. */
const textLine = (text: string, muted: boolean, before: View<Action> | null = null, detail = ""): View<Action> =>
  v("span", { class: "nav-line" + (muted ? " muted" : "") }, before, v("span", { class: "nav-text" }, text), detail ? v("span", { class: "nav-detail" }, detail) : null);

/**
 * One entry: the link (named by its title, described by the summary beside it, which only a reader hears),
 * then the line buttons beside it. `place` keeps the ids of the rail's and Home's copies apart.
 */
function entryNode(e: Entry, place: string): View<Action> {
  const uid = "nav-" + place + "-" + e.id.replace(/[^A-Za-z0-9]/g, "-");
  const lines = e.lines.map((l) => textLine(l.text, e.notRunning, e.notRunning ? null : indicator(l.activity, l.progress, "sm"), l.detail));
  if (e.empty) lines.push(textLine(e.empty, true));
  if (e.more > 0) lines.push(textLine("+" + e.more + " more", true));
  const link = v(
    "a",
    { class: "nav-link", href: e.href, "aria-labelledby": uid + "-t", "aria-describedby": uid + "-d", "aria-current": e.current ? "page" : undefined },
    v("span", { class: "nav-head" }, glyph<Action>(e.icon, "i"), v("span", { class: "nav-title", id: uid + "-t" }, e.title), e.activity === "idle" ? null : indicator(e.activity, e.progress, "")),
    v("span", { class: "nav-lines", "aria-hidden": "true" }, lines),
  );
  // aria-disabled, not disabled: a disabled button loses the focus, and the line is busy right after the press.
  // A button's key is its line's, so the focus stays on it when lines come or go.
  const acts = v(
    "span",
    { class: "nav-acts" },
    e.lines.map((l, i) =>
      l.action
        ? v(
          "button",
          {
            key: l.fid,
            type: "button",
            class: "nav-act",
            "aria-label": l.action.label,
            title: l.action.label,
            "aria-disabled": l.busy ? "true" : undefined,
            on: { click: { type: "act", id: e.id, action: l.action.id, key: l.key, label: l.action.label } },
          },
          glyph<Action>(l.action.icon, "i sm"),
        )
        : v("span", { key: "slot " + i, class: "nav-slot" })
    ),
  );
  return v(
    "div",
    { key: e.id, class: "nav-ext", "data-activity": e.activity, "data-state": e.notRunning ? "not_running" : "live" },
    link,
    v("span", { class: "vh", id: uid + "-d", "aria-hidden": "true" }, e.description),
    acts,
  );
}

/** A root drawing `nav`'s entries through `draw` on `host`, until the returned function is called. */
function entriesRoot(host: HostElement, nav: Nav, world: World, anchor: string | null, draw: (entries: readonly Entry[]) => View<Action>[]): () => void {
  const root = mountRoot<readonly Entry[], Action, Act>(
    host,
    { init: { state: nav.entries(anchor), effects: [] }, update, view: draw },
    world,
    (a) => nav.act(a.id, a.action, a.key, a.label),
  );
  root.onStop(nav.changed(() => root.dispatch({ type: "entries", entries: nav.entries(anchor) })));
  return root.stop;
}

/** The entries placed after the rail's anchor `anchor` (its `data-nav-after`), drawn in the anchor's host. */
export function railEntries(host: HostElement, nav: Nav, world: World, anchor: string): () => void {
  return entriesRoot(host, nav, world, anchor, (entries) => entries.map((e) => entryNode(e, "rail")));
}

const GROUP_HEAD = "nav-group-h";

/** Home's "On this node" group (phone width): every entry, as in the rail; nothing while there are none. */
export function homeGroup(host: HostElement, nav: Nav, world: World): () => void {
  return entriesRoot(host, nav, world, null, (entries) =>
    entries.length
      ? [
        v(
          "section",
          { class: "nav-group phone-only", "aria-labelledby": GROUP_HEAD },
          v("h2", { id: GROUP_HEAD, class: "nav-group-h" }, "On this node"),
          v("div", { class: "nav-list" }, entries.map((e) => entryNode(e, "home"))),
        ),
      ]
      : []);
}

type Dot = { readonly type: "dot"; readonly on: boolean };

/** The Home tab's dot, in a host inside the tab: while shown, the tab's name reads "Home, activity". */
export function homeDotMark(host: HostElement, nav: Nav, world: World): () => void {
  const d = viewsOf<Dot>();
  const root = mountRoot<boolean, Dot, never>(
    host,
    {
      init: { state: nav.dot(), effects: [] },
      update: (_, a) => ({ state: a.on, effects: [] }),
      view: (on) => (on ? [d("span", { class: "nav-dot", "aria-hidden": "true" }), d("span", { class: "vh" }, HOME_DOT_TEXT)] : []),
    },
    world,
    () => {},
  );
  root.onStop(nav.changed(() => root.dispatch({ type: "dot", on: nav.dot() })));
  return root.stop;
}

/** The live region (`#nav-live`, a polite status): what the entries announce, through navLogic.js's announcer. */
export function liveRegion(host: HostElement, nav: Nav, world: World): () => void {
  // One wait at a time: a newer text's wait replaces the one before (whose text the update would drop).
  let waiting = () => {};
  const root = mountRoot<Announcer, AnnouncerAction, AnnouncerEffect>(
    host,
    { init: { state: SILENT, effects: [] }, update: announcer, view: (s) => (s.text ? [s.text] : []) },
    world,
    (wait, act) => {
      waiting();
      waiting = world.later(wait.ms, () => act({ type: "shown", seq: wait.seq, text: wait.text }));
    },
  );
  root.onStop(() => waiting());
  root.onStop(nav.said((text) => root.dispatch({ type: "say", text })));
  return root.stop;
}

/** The nav and the world it runs in, once init() has run. */
let running: { nav: Nav; world: World } | null = null;

/**
 * Home's group as a part of Home's page (home.ts): Home mounts it once per view in a host of its own, and
 * stops it when it is left. Before init(), nothing.
 */
export const mountHomeNav: Part = (host) => (running ? homeGroup(host, running.nav, running.world) : undefined);

/** Find the places in the rail, the Home tab's dot and the live region, follow the registry, and draw. app.js calls it after initExtensions. */
export function init(): void {
  const world: World = {
    doc: document,
    frames: pageFrames,
    report: reportFault,
    registry: extensions,
    onRegistry: onExtensionsChange,
    hash: () => location.hash,
    moved: (heard) => {
      addEventListener("hashchange", heard);
      return () => removeEventListener("hashchange", heard);
    },
    later: (ms, then) => {
      const timer = setTimeout(then, ms);
      return () => clearTimeout(timer);
    },
    icons: (name) => !!document.getElementById("i-" + name),
  };
  const nav = startNav(world);
  running = { nav, world };
  for (const el of $$("[data-nav-after]")) railEntries(el, nav, world, el.dataset.navAfter || "");
  for (const el of $$("[data-nav-dot]")) homeDotMark(el, nav, world);
  const live = $("#nav-live");
  if (live) liveRegion(live, nav, world);
  setNavRefresher((pkg: string) => nav.refreshOf(pkg)); // host.refreshNav
}

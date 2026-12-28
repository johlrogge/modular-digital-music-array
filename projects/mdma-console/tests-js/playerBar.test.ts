/// <reference lib="deno.ns" />
// Deno.test's types; deno.json leaves deno.ns out so browser code can't use Deno
// The player bar at every width: its speaker button is the way to unmute the node, so the bar shows one
// at every width (#298); the transport sits centred, apart from the speaker and the other icons (#299).
// The bar is app.html's own markup, read into the in-memory page, and each of its elements gets what
// app.css's rules give it at a window width: the rules that apply at that width (plain ones and those in
// `@media (min-width/max-width)`), the most specific and then the last winning, as a browser cascades
// them. Rules for a state (:hover, ::before) are left out. Nothing is laid out here, so "centred" and
// "not clipped" are arithmetic on the CSS: the bar is a grid of three tracks whose outer two are alike, so
// the middle one is centred, and each group's controls fit the narrowest its track can be.
import { Browser, type El, install } from "./fakeBrowser.ts";
import { assertEquals } from "./fakeNode.ts";

// deno-lint-ignore no-explicit-any
type Any = any;
const g = globalThis as Any;

const css = Deno.readTextFileSync(new URL("../static/app.css", import.meta.url)).replace(/\/\*[\s\S]*?\*\//g, "");
const html = Deno.readTextFileSync(new URL("../templates/app.html", import.meta.url));

/* ------------------------------------------------------------ app.html's bar on the in-memory page */

const doc = new Browser();
install(doc);
g.setInterval = () => 0;
g.innerWidth = 375;
g.location = { hash: "#/home" };

const VOID = new Set(["input", "img", "br", "use", "path", "meta", "link"]);

/** The markup from `<div ... id="npbar"` to its closing tag, as elements; text is left out. */
function barFromTemplate(): El {
  const from = html.indexOf('<div class="npbar"');
  const stack: El[] = [];
  let root: El | null = null;
  for (const m of html.slice(from).matchAll(/<(\/?)([a-z][a-z0-9-]*)([^>]*?)(\/?)>/g)) {
    const [, closing, tag, attrs, selfClosing] = m;
    if (closing) {
      stack.pop();
      if (stack.length === 0) break;
      continue;
    }
    const e = doc.el(tag!, Object.fromEntries([...attrs!.matchAll(/([\w-]+)(?:="([^"]*)")?/g)].map((a) => [a[1]!, a[2] ?? ""])));
    if (stack.length) stack.at(-1)!.append(e);
    else root = e;
    if (!selfClosing && !VOID.has(tag!)) stack.push(e);
  }
  return root!;
}

const bar = barFromTemplate();
doc.body.append(bar, doc.el("div", { id: "overlays" }), doc.el("div", { id: "toast" }));
for (const id of ["app", "p-art", "p-artist", "p-from", "p-kick", "p-marks", "p-meta", "p-tint", "p-title", "player", "scrim"]) {
  doc.body.append(doc.el(id === "p-artist" ? "a" : "div", { id }));
}

/* ------------------------------------------------------------ app.css's cascade at a width */

type Rule = { media: string | null; selectors: string[]; decls: Record<string, string>; order: number };

/** Every rule of app.css with the @media it sits in (null at the top level). */
function cssRules(): Rule[] {
  const rules: Rule[] = [];
  let media: string | null = null;
  let depth = 0;
  let at = 0;
  for (const m of css.matchAll(/([^{}]*)\{|\}/g)) {
    if (m[0] === "}") {
      if (--depth === 0) media = null;
      continue;
    }
    depth++;
    const head = m[1]!.trim();
    if (head.startsWith("@media")) media = head.slice(6).trim();
    if (head.startsWith("@")) continue;
    const body = css.slice(m.index! + m[0].length, css.indexOf("}", m.index!));
    const decls = Object.fromEntries(
      body.split(";").filter((d) => d.includes(":")).map((d) => [d.slice(0, d.indexOf(":")).trim(), d.slice(d.indexOf(":") + 1).trim()]),
    );
    rules.push({ media, selectors: head.split(",").map((s) => s.trim()), decls, order: at++ });
  }
  return rules;
}
const RULES = cssRules();

/** Whether a media query of min-width/max-width parts holds at `width`; any other feature (hover, motion) does not. */
function mediaAt(media: string | null, width: number): boolean {
  if (media === null) return true;
  return media.split(/\s+and\s+/).every((part) => {
    const m = /^\((min|max)-width:\s*(\d+)px\)$/.exec(part.trim());
    if (!m) return false;
    return m[1] === "min" ? width >= Number(m[2]) : width <= Number(m[2]);
  });
}

/** Ids, then classes, attributes and pseudo-classes, then tags. */
function specificity(selector: string): number {
  const ids = (selector.match(/#[\w-]+/g) ?? []).length;
  const classes = (selector.match(/\.[\w-]+|\[[^\]]+\]|:[\w-]+/g) ?? []).length;
  const tags = (selector.replace(/\[[^\]]+\]/g, "").match(/(^|[\s>])[a-z][a-z0-9-]*/g) ?? []).length;
  return ids * 10000 + classes * 100 + tags;
}

/**
 * Whether `e` matches `selector`. A state's (:hover, ::before, :not(...)), the universal one and the sibling
 * combinators never do: no rule for the bar's controls uses them for display. Any other selector the
 * in-memory page cannot read throws.
 */
function selects(e: El, selector: string): boolean {
  if (/::|:(?!focus-within)|\*|[+~]/.test(selector)) return false;
  return e.matches(selector);
}

/** `property` of `e` as app.css cascades it at `width`, its var() read from :root at that width. */
function cascaded(e: El, property: string, width: number): string | null {
  let best: { spec: number; order: number; value: string } | null = null;
  for (const r of RULES) {
    if (!(property in r.decls) || !mediaAt(r.media, width)) continue;
    for (const s of r.selectors) {
      if (!selects(e, s)) continue;
      const spec = specificity(s);
      if (!best || spec > best.spec || (spec === best.spec && r.order > best.order)) best = { spec, order: r.order, value: r.decls[property]! };
    }
  }
  return best && best.value.replace(/var\((--[\w-]+)\)/g, (_, name) => rootVar(name, width));
}

function rootVar(name: string, width: number): string {
  const set = RULES.filter((r) => r.selectors.includes(":root") && name in r.decls && mediaAt(r.media, width));
  return set.at(-1)!.decls[name]!;
}

/** Gives every element of the bar the display app.css gives it at `width`, as a browser computes it. */
function layOut(width: number): void {
  g.innerWidth = width;
  const all = (e: El): El[] => [e, ...elements(e).flatMap(all)];
  for (const e of all(bar)) e.computedStyle = { display: cascaded(e, "display", width) ?? "block", visibility: "visible" };
}

const elements = (e: El): El[] => e.children.filter((c): c is El => c instanceof Object && "tag" in (c as object));
/** A length in px (a bare 0 too); anything else is NaN, so a sum with it fails its comparison. */
const px = (v: string | null) => Number(/^(-?\d+(?:\.\d+)?)(?:px)?$/.exec(v ?? "")?.[1] ?? NaN);

/** The bar's speaker buttons a person sees at `width`. */
function shownMutes(width: number): El[] {
  layOut(width);
  return bar.querySelectorAll("[data-mute]").filter((b) => b.checkVisibility());
}

/* ------------------------------------------------------------ the page's own wiring */

const core = await import("../static/js/core.js");
const player = await import("../static/js/player.js");
core.init();
player.init();
const muted: unknown[] = [];
core.actions.mute = (m: unknown) => (muted.push(m), Promise.resolve(true));

// A track plays, so player.js shows the bar and its Like (the most controls the narrow bar has at once).
const A = "sha256:" + "a".repeat(64);
const store = core.store as unknown as { tracks: Map<string, unknown>; order: string[] };
store.tracks = new Map([[A, { hash: A, title: "Song a", artist: "Ann", album: "Al", marks: [] }]]);
store.order = [A];
const playing = (muted: boolean) => core.applyPlayer({ state: "playing", now: A, queue: [], output: "running", muted });
playing(false);

const WIDTHS = [320, 374, 375, 479, 480, 599, 600, 1023, 1024, 1440];

Deno.test("the bar shows exactly one speaker button at every width, a phone's and a narrow window's too", () => {
  assertEquals(WIDTHS.map((w) => [w, shownMutes(w).length]), WIDTHS.map((w) => [w, 1]));
});

/** The bar's groups a person sees at `width`, in order: those in its grid (not the absolutely placed progress line). */
function shownGroups(width: number): El[] {
  layOut(width);
  return elements(bar).filter((e) => e.checkVisibility() && cascaded(e, "position", width) !== "absolute");
}

/** The widths of the controls a person sees in `group` at `width`, side by side. */
const controlsWidth = (group: El, width: number) =>
  group.querySelectorAll("button").filter((c) => c.checkVisibility()).reduce((sum, c) => sum + px(cascaded(c, "width", width)), 0);

/** A grid track list's tracks: `minmax(a,b)`, `auto` or a length, split at the top-level spaces. */
const tracksOf = (v: string) => v.match(/minmax\([^)]*\)|\S+/g)!;

/** The least a track can be (`auto`: what it holds), and the most a fixed one is (a flexible or auto one: null). */
function track(t: string, holds: number): { min: number; max: number | null } {
  if (t === "auto") return { min: holds, max: holds };
  const m = /^minmax\(([^,]+),([^)]+)\)$/.exec(t);
  if (!m) return { min: px(t), max: px(t) };
  return { min: px(m[1]!.trim()), max: m[2]!.trim().endsWith("fr") ? null : px(m[2]!.trim()) };
}

Deno.test("at every width the bar is three groups, the transport in the middle, the speaker apart on the right", () => {
  const seen = WIDTHS.map((w) => {
    const groups = shownGroups(w);
    const has = (g: El | undefined, sel: string) => !!g && g.querySelectorAll(sel).some((b) => b.checkVisibility());
    return [w, cascaded(bar, "display", w), groups.length, has(groups[0], ".info"), has(groups[1], "[data-pp]"), has(groups[1], "[data-next]"), has(groups[1], "[data-mute]"), has(groups[2], "[data-mute]")];
  });
  assertEquals(seen, WIDTHS.map((w) => [w, "grid", 3, true, true, true, false, true]));
});

Deno.test("at every width the middle track is centred: the outer two are alike and grow alike", () => {
  const seen = WIDTHS.map((w) => {
    const tracks = tracksOf(cascaded(bar, "grid-template-columns", w)!);
    return [w, tracks.length, tracks[0] === tracks[2], tracks[0]!.endsWith("1fr)")];
  });
  assertEquals(seen, WIDTHS.map((w) => [w, 3, true, true]));
});

Deno.test("at every width each group's controls fit the narrowest its track can be, with the bar's padding and gaps", () => {
  const seen = WIDTHS.map((w) => {
    const [now, middle, side] = shownGroups(w);
    const pad = cascaded(bar, "padding", w)!.split(/\s+/).map(px); // 1 to 4 values, as CSS reads them
    const [padRight, padLeft] = [pad[1] ?? pad[0], pad[3] ?? pad[1] ?? pad[0]];
    const gap = px(cascaded(bar, "gap", w));
    const inner = w - px(cascaded(bar, "left", w)) - px(cascaded(bar, "right", w)) - padLeft! - padRight! - 2 * gap;
    const [outer, centre] = tracksOf(cascaded(bar, "grid-template-columns", w)!).map((t, i) => track(t, i === 1 ? controlsWidth(middle!, w) : 0));
    // The middle at its widest leaves the outer two the least: half the rest each, never under their minimum.
    const least = Math.max(outer!.min, (inner - (centre!.max ?? controlsWidth(middle!, w))) / 2);
    const art = px(cascaded(now!.querySelector(".art")!, "width", w));
    return [w, controlsWidth(side!, w) <= least, controlsWidth(middle!, w) <= (centre!.max ?? Infinity), art <= least];
  });
  assertEquals(seen, WIDTHS.map((w) => [w, true, true, true]));
});

Deno.test("a narrow bar gives up Like, then Listen, before the speaker: each is in the full player too", () => {
  const sideOf = (w: number) => elements(shownGroups(w)[2]!).filter((c) => c.checkVisibility()).map((c) => c.getAttribute("aria-label"));
  assertEquals([sideOf(320), sideOf(375), sideOf(480)], [["Mute"], ["Mute", "Listen on this device"], ["Like Song a", "Mute", "Listen on this device"]]);
});

Deno.test("the narrow bar's speaker button keeps its label, says muted when the node is, and a press unmutes", () => {
  playing(true);
  const button = shownMutes(375)[0]!;
  const painted = [button.getAttribute("aria-label"), button.getAttribute("aria-pressed"), button.disabled];
  muted.splice(0);
  button.click();
  playing(false);
  button.click();
  assertEquals([painted, button.getAttribute("aria-pressed"), muted], [["Mute", "true", false], "false", [false, true]]);
});

/* ------------------------------------------------------------ back to start (#300) */

const UUID = "0b7c6c8e-2f0a-4b8e-9d1e-5a6b7c8d9e0f";
const seeks: unknown[] = [];
core.actions.seek = (body: unknown) => (seeks.push(body), Promise.resolve(true));
const restart = (width: number) => shownGroups(width)[1]!.querySelectorAll("[data-restart]").filter((b) => b.checkVisibility());

Deno.test("at every width the transport has a Back to start control beside play", () => {
  playing(false);
  assertEquals(WIDTHS.map((w) => [w, restart(w).map((b) => b.getAttribute("aria-label"))]), WIDTHS.map((w) => [w, ["Back to start"]]));
});

Deno.test("Back to start seeks the playing track to 0:00 exactly, naming it as the node does; paused too", () => {
  seeks.splice(0);
  playing(false);
  restart(375)[0]!.click();
  core.applyPlayer({ state: "paused", now: A, queue: [], output: "running", muted: false });
  restart(1440)[0]!.click();
  assertEquals(seeks, [{ to_ms: 0, placement: "free", hash: A }, { to_ms: 0, placement: "free", hash: A }]);
  playing(false);
});

Deno.test("Back to start seeks a playing recording by the node's own name for it", () => {
  seeks.splice(0);
  core.applyPlayer({ state: "playing", now: { recording: UUID }, queue: [], output: "running", muted: false });
  restart(375)[0]!.click();
  assertEquals(seeks, [{ to_ms: 0, placement: "free", hash: { recording: UUID } }]);
  playing(false);
});

Deno.test("with nothing playing, or offline, Back to start is disabled and sends nothing", () => {
  seeks.splice(0);
  core.applyPlayer({ state: "idle", now: null, queue: [A], output: "running", muted: false });
  const idle = restart(375)[0]!;
  const idleDisabled = idle.disabled;
  idle.click();
  playing(false);
  const p = core.store.player as unknown as { offline: boolean };
  p.offline = true;
  core.emit("player");
  const offline = restart(375)[0]!;
  const offlineDisabled = offline.disabled;
  offline.click();
  p.offline = false;
  core.emit("player");
  assertEquals([idleDisabled, offlineDisabled, seeks, restart(375)[0]!.disabled], [true, true, [], false]);
});

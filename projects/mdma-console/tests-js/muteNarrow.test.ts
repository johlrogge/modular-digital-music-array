/// <reference lib="deno.ns" />
// Deno.test's types; deno.json leaves deno.ns out so browser code can't use Deno
// Mute at every width (#298): the player bar's speaker button is the way to unmute the node, so the bar
// shows one at every width. The bar is app.html's own markup, read into the in-memory page, and each of
// its elements gets the `display` that app.css's rules give it at a window width: the rules that apply at
// that width (plain ones and those in `@media (min-width/max-width)`), the most specific and then the
// last winning, as a browser cascades them. Rules for a state (:hover, ::before) are left out. Nothing is
// laid out here, so "not clipped" is an arithmetic on the CSS: the narrow bar's controls do not shrink
// (the title does), and their widths with the bar's padding and gap fit a 320 px window.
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

const WIDTHS = [320, 375, 599, 600, 1023, 1024, 1440];

Deno.test("the bar shows exactly one speaker button at every width, a phone's and a narrow window's too", () => {
  assertEquals(WIDTHS.map((w) => [w, shownMutes(w).length]), WIDTHS.map((w) => [w, 1]));
});

Deno.test("a narrow bar's speaker button is not clipped: its controls keep their width, and with the bar's padding and gap fit 320 px", () => {
  const width = 320;
  layOut(width);
  const group = shownMutes(width)[0]!.parentElement!;
  // A track plays: Like is shown, and Next (Back takes its place in a preview, never both).
  const shownWhilePlaying = elements(group).filter((c) => c.checkVisibility());
  const controlsWidth = shownWhilePlaying.reduce((sum, c) => sum + px(cascaded(c, "width", width)), 0);
  const [padTop, padRight, padBottom, padLeft] = cascaded(bar, "padding", width)!.split(/\s+/).map(px);
  const room = width - px(cascaded(bar, "left", width)) - px(cascaded(bar, "right", width)) - padLeft! - padRight! - px(cascaded(bar, "gap", width));
  assertEquals(
    [padTop, padBottom, cascaded(group, "flex-shrink", width) ?? "1", cascaded(bar.querySelector(".now")!, "min-width", width), cascaded(bar, "overflow", width)],
    [0, 0, "1", "0", "hidden"],
  );
  // flex-shrink 1 with min-width auto keeps a flex item's content width: the title (min-width 0) gives way first.
  assertEquals([cascaded(group, "min-width", width), controlsWidth <= room, shownWhilePlaying.length], [null, true, 5]);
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

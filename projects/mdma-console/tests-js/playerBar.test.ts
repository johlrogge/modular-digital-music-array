/// <reference lib="deno.ns" />
// Deno.test's types; deno.json leaves deno.ns out so browser code can't use Deno
// The player bar at every width: its speaker button is the way to unmute the node, so the bar shows one
// at every width (#298); from 600 px the transport sits centred, apart from the speaker and the other icons,
// and under it the title takes the room (#299); Previous goes back to 0:00 past 3 s (#300). The bar is app.html's own markup, read into the
// in-memory page, and each of its elements gets what app.css's rules give it at a window width.
//
// The CSS reader is a simplified cascade, not a browser's: the rules that apply at that width (plain ones
// and those in `@media` of min-width/max-width only), !important first, then the most specific, then the
// last. No inheritance, layers, shorthands or custom properties but :root's. A rule it cannot read (a state
// or pseudo-element, :not/:has, sibling combinators, the universal selector, another media feature,
// @supports) is skipped; one that sets display or visibility and names the bar or one of its classes or
// attributes throws, unless SKIPPED says why it may be skipped. Nothing is laid out here, so "centred" and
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
  for (const m of html.slice(from).replace(/<!--[\s\S]*?-->/g, "").matchAll(/<(\/?)([a-z][a-z0-9-]*)([^>]*?)(\/?)>/g)) {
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

const elements = (e: El): El[] => e.children.filter((c): c is El => c instanceof Object && "tag" in (c as object));
const below = (e: El): El[] => [e, ...elements(e).flatMap(below)];

/* ------------------------------------------------------------ app.css's cascade at a width */

type Decl = { value: string; important: boolean };
type Rule = { media: string | null; readable: boolean; selectors: string[]; decls: Record<string, Decl>; order: number };

/** Every rule of app.css with the @media it sits in (null at the top level); in @supports or another at-rule, not readable. @keyframes' steps are no rules. */
function cssRules(): Rule[] {
  const rules: Rule[] = [];
  const context: string[] = [];
  let at = 0;
  for (const m of css.matchAll(/([^{}]*)\{|\}/g)) {
    if (m[0] === "}") {
      context.pop();
      continue;
    }
    const head = m[1]!.trim();
    context.push(head);
    if (head.startsWith("@") || context.some((c) => c.startsWith("@keyframes"))) continue;
    const outer = context.slice(0, -1);
    const media = outer.find((c) => c.startsWith("@media"))?.slice(6).trim() ?? null;
    const body = css.slice(m.index! + m[0].length, css.indexOf("}", m.index!));
    const decls = Object.fromEntries(
      body.split(";").filter((d) => d.includes(":")).map((d) => {
        const value = d.slice(d.indexOf(":") + 1).trim();
        const important = /!\s*important$/.test(value);
        return [d.slice(0, d.indexOf(":")).trim(), { value: value.replace(/\s*!\s*important$/, ""), important }];
      }),
    );
    const readable = outer.every((c) => c.startsWith("@media") && mediaReadable(c.slice(6).trim()));
    rules.push({ media, readable, selectors: head.split(",").map((s) => s.trim()), decls, order: at++ });
  }
  return rules;
}

const WIDTH_PART = /^\((min|max)-width:\s*(\d+)px\)$/;
const mediaReadable = (media: string) => media.split(/\s+and\s+/).every((part) => WIDTH_PART.test(part.trim()));

/** Whether a media query of min-width/max-width parts holds at `width`. */
function mediaAt(media: string | null, width: number): boolean {
  if (media === null) return true;
  return media.split(/\s+and\s+/).every((part) => {
    const m = WIDTH_PART.exec(part.trim())!;
    return m[1] === "min" ? width >= Number(m[2]) : width <= Number(m[2]);
  });
}

/** What the in-memory page can match: tags, #id, .class, [attr], [attr=value], :focus-within, descendant and `>`. */
const selectorReadable = (s: string) => !/::|:(?!focus-within)|\*|[+~(]/.test(s);
/** fakeBrowser wants attribute values quoted. */
const quoted = (s: string) => s.replace(/\[([\w-]+)=([^\]"]+)\]/g, '[$1="$2"]');

/** The classes the bar's markup has, and those its ancestors may have (app.html's `.app`, core.js's `offline` and `paused`). */
const BAR_WORDS = new Set(["app", "offline", "paused", ...below(bar).flatMap((e) => [...(e.getAttribute("class") ?? "").split(/\s+/).filter(Boolean)])]);
const BAR_ATTRS = new Set(below(bar).flatMap((e) => [...e.attributes.keys()]).filter((a) => a !== "class" && a !== "id"));
/**
 * Whether `s` may match something in the bar: every class and attribute it asks for (leaving out what is in a
 * :not() or :has() argument) is one the bar or its ancestors can have, and it asks for at least one.
 */
function namesTheBar(s: string): boolean {
  const bare = s.replace(/\([^()]*(\([^()]*\))?[^()]*\)/g, "");
  const classes = [...bare.matchAll(/\.([\w-]+)/g)].map((m) => m[1]!);
  const attrs = [...bare.matchAll(/\[([\w-]+)/g)].map((m) => m[1]!);
  return classes.length + attrs.length > 0 && classes.every((c) => BAR_WORDS.has(c)) && attrs.every((a) => BAR_ATTRS.has(a));
}

/** Rules the reader cannot read that set display or visibility and name the bar, each with why skipping it is safe. */
const SKIPPED: Record<string, string> = {
  ".npbar .info:has(.listen-note:not([hidden])) #bar-artist": "hides the artist line while the listen note shows: text, not a control",
};

/** The rules the reader skips that could hide something in the bar: each must be in SKIPPED. */
function hidingSkips(): string[] {
  return RULES.flatMap((r) =>
    "display" in r.decls || "visibility" in r.decls
      ? r.selectors.filter((s) => (!r.readable || !selectorReadable(s)) && namesTheBar(s))
      : []
  );
}

/** Ids, then classes, attributes and pseudo-classes, then tags. */
function specificity(selector: string): number {
  const ids = (selector.match(/#[\w-]+/g) ?? []).length;
  const classes = (selector.match(/\.[\w-]+|\[[^\]]+\]|:[\w-]+/g) ?? []).length;
  const tags = (selector.replace(/\[[^\]]+\]/g, "").match(/(^|[\s>])[a-z][a-z0-9-]*/g) ?? []).length;
  return ids * 10000 + classes * 100 + tags;
}

const RULES = cssRules();
const unknownSkips = hidingSkips().filter((s) => !(s in SKIPPED));
if (unknownSkips.length) throw new Error("playerBar.test.ts: cannot read rules that may hide part of the bar:\n" + unknownSkips.join("\n"));

/** `property` of `e` as app.css cascades it at `width`, its var() read from :root at that width. */
function cascaded(e: El, property: string, width: number): string | null {
  let best: { important: boolean; spec: number; order: number; value: string } | null = null;
  for (const r of RULES) {
    const d = r.decls[property];
    if (!d || !r.readable || !mediaAt(r.media, width)) continue;
    for (const s of r.selectors) {
      if (!selectorReadable(s) || !e.matches(quoted(s))) continue;
      const c = { important: d.important, spec: specificity(s), order: r.order, value: d.value };
      const wins = !best || (c.important !== best.important ? c.important : c.spec !== best.spec ? c.spec > best.spec : c.order > best.order);
      if (wins) best = c;
    }
  }
  return best && best.value.replace(/var\((--[\w-]+)\)/g, (_, name) => rootVar(name, width));
}

function rootVar(name: string, width: number): string {
  const set = RULES.filter((r) => r.selectors.includes(":root") && name in r.decls && r.readable && mediaAt(r.media, width));
  return set.at(-1)!.decls[name]!.value;
}

/** Gives every element of the bar the display and visibility app.css gives it at `width`. */
function layOut(width: number): void {
  g.innerWidth = width;
  for (const e of below(bar)) e.computedStyle = { display: cascaded(e, "display", width) ?? "block", visibility: cascaded(e, "visibility", width) ?? "visible" };
}

/** A length in px (a bare 0 too); anything else is NaN, so a sum with it fails its comparison. */
const px = (v: string | null) => Number(/^(-?\d+(?:\.\d+)?)(?:px)?$/.exec(v ?? "")?.[1] ?? NaN);

/** What a person sees: `e` shown, visibility included. */
const seen = (e: El) => e.checkVisibility({ visibilityProperty: true });

/** The bar's speaker buttons a person sees at `width`. */
function shownMutes(width: number): El[] {
  layOut(width);
  return bar.querySelectorAll("[data-mute]").filter(seen);
}

/** The bar's groups a person sees at `width`, in order: those in its grid (not the absolutely placed progress line). */
function shownGroups(width: number): El[] {
  layOut(width);
  return elements(bar).filter((e) => seen(e) && cascaded(e, "position", width) !== "absolute");
}

/** The width of the controls a person sees in `group` at `width`, side by side with their containers' gaps. */
function controlsWidth(group: El, width: number): number {
  const buttons = group.querySelectorAll("button").filter(seen);
  const rows = new Set(buttons.map((b) => b.parentElement!));
  const gaps = [...rows].reduce((sum, row) => sum + px(cascaded(row, "gap", width) ?? "0") * (buttons.filter((b) => b.parentElement === row).length - 1), 0);
  return buttons.reduce((sum, c) => sum + px(cascaded(c, "width", width)), gaps);
}

/** A grid track list's tracks: `minmax(a,b)`, `auto` or a length, split at the top-level spaces. */
const tracksOf = (v: string) => v.match(/minmax\([^)]*\)|\S+/g)!;

/** The least a track can be (`auto`: what it holds), and the most a fixed one is (a flexible one: null). */
function track(t: string, holds: number): { min: number; max: number | null } {
  if (t === "auto") return { min: holds, max: holds };
  const m = /^minmax\(([^,]+),([^)]+)\)$/.exec(t);
  if (!m) return { min: px(t), max: px(t) };
  return { min: px(m[1]!.trim()), max: m[2]!.trim().endsWith("fr") ? null : px(m[2]!.trim()) };
}

/* ------------------------------------------------------------ the page's own wiring */

const core = await import("../static/js/core.js");
const player = await import("../static/js/player.js");
core.init();
player.init();
const muted: unknown[] = [];
core.actions.mute = (m: unknown) => (muted.push(m), Promise.resolve(true));
const seeks: unknown[] = [];
core.actions.seek = (body: unknown) => (seeks.push(body), Promise.resolve(true));

const A = "sha256:" + "a".repeat(64);
const UUID = "0b7c6c8e-2f0a-4b8e-9d1e-5a6b7c8d9e0f";
const store = core.store as unknown as { tracks: Map<string, unknown>; order: string[]; player: { offline: boolean } };
store.tracks = new Map([[A, { hash: A, title: "Song a", artist: "Ann", album: "Al", marks: [] }]]);
store.order = [A];

/**
 * Each test's start: the node's player as `p` says (by default the track A playing, unmuted: player.js shows
 * the bar and its Like, the most controls the bar has at once), online unless `offline`, painted, and
 * nothing pressed yet.
 */
function given(p: { state?: string; now?: unknown; queue?: string[]; muted?: boolean; offline?: boolean; position_ms?: number } = {}): void {
  const { offline = false, ...body } = p;
  store.player.offline = offline;
  core.applyPlayer({ state: "playing", now: A, queue: [], output: "running", muted: false, position_ms: 60_000, duration_ms: 200_000, ...body });
  core.emit("player");
  muted.splice(0);
  seeks.splice(0);
  const said = doc.querySelector("#toast-msg");
  if (said) said.textContent = "";
}

/** What the toast says, once its frame is drawn. */
function toastSays(): string {
  doc.animate();
  return doc.querySelector("#toast-msg")?.textContent ?? "";
}

const WIDTHS = [320, 359, 360, 399, 400, 479, 480, 599, 600, 1023, 1024, 1440];
/** From here the transport is centred (#299); under it the title takes the room (Joakim, Ludwig 1554). */
const CENTRED_FROM = 600;
/** The least the bar's title may be at any width: about 12 characters of it at the narrow bar's size. */
const MIN_TITLE = 100;

/* ------------------------------------------------------------ the reader */

Deno.test("the reader skips only the bar rules it says why it may: none that could hide a control", () => {
  assertEquals(hidingSkips(), Object.keys(SKIPPED));
});

Deno.test("the reader puts !important first, then specificity, then order", () => {
  const span = doc.el("span", { class: "x" });
  const saved = RULES.splice(0);
  try {
    RULES.push(
      { media: null, readable: true, selectors: [".x"], decls: { display: { value: "block", important: true } }, order: 0 },
      { media: null, readable: true, selectors: ["span.x"], decls: { display: { value: "flex", important: false } }, order: 1 },
      { media: null, readable: true, selectors: [".x"], decls: { visibility: { value: "hidden", important: false } }, order: 2 },
      { media: null, readable: true, selectors: ["span.x"], decls: { visibility: { value: "visible", important: false } }, order: 3 },
      { media: null, readable: true, selectors: [".x"], decls: { visibility: { value: "collapse", important: false } }, order: 4 },
    );
    assertEquals([cascaded(span, "display", 375), cascaded(span, "visibility", 375)], ["block", "visible"]);
  } finally {
    RULES.splice(0, RULES.length, ...saved);
  }
});

/* ------------------------------------------------------------ one set of controls (#298, #299) */

Deno.test("the bar has one of each control, laid out by width, not a copy per width", () => {
  given();
  const count = (sel: string) => bar.querySelectorAll(sel).length;
  assertEquals(
    ["[data-mute]", "[data-prev]", "[data-pp]", "[data-next]", "[data-back]", "[data-like-now]", "[data-listen]", "[data-open-queue]", "[data-seek]"].map(count),
    [1, 1, 1, 1, 1, 1, 1, 1, 1],
  );
});

Deno.test("the bar shows exactly one speaker button at every width, a phone's and a narrow window's too", () => {
  given();
  assertEquals(WIDTHS.map((w) => [w, shownMutes(w).length]), WIDTHS.map((w) => [w, 1]));
});

Deno.test("at every width the bar is three groups, the transport in the middle, the speaker apart on the right", () => {
  given();
  const at = WIDTHS.map((w) => {
    const groups = shownGroups(w);
    const has = (g: El | undefined, sel: string) => !!g && g.querySelectorAll(sel).some(seen);
    return [w, cascaded(bar, "display", w), groups.length, has(groups[0], ".info"), has(groups[1], "[data-pp]"), has(groups[1], "[data-next]"), has(groups[1], "[data-mute]"), has(groups[2], "[data-mute]")];
  });
  assertEquals(at, WIDTHS.map((w) => [w, "grid", 3, true, true, true, false, true]));
});

Deno.test("wide, the bar adds the seek and Up next and has no mini progress; narrow, the other way round", () => {
  given();
  const shown = (w: number) => {
    layOut(w);
    return ["[data-seek]", "[data-open-queue]", ".mini-progress"].map((sel) => seen(bar.querySelector(sel)!));
  };
  assertEquals([shown(375), shown(1023), shown(1024)], [[false, false, true], [false, false, true], [true, true, false]]);
});

Deno.test("wide, play is painted as the accent; narrow, as the other icons", () => {
  given();
  const pp = bar.querySelector("[data-pp]")!;
  assertEquals([cascaded(pp, "background", 375), cascaded(pp, "background", 1024)], ["none", rootVar("--accent", 1024)]);
});

Deno.test("from 600 px the middle track is centred: the outer two are alike and grow alike", () => {
  given();
  const wide = WIDTHS.filter((w) => w >= CENTRED_FROM);
  const at = wide.map((w) => {
    const tracks = tracksOf(cascaded(bar, "grid-template-columns", w)!);
    return [w, tracks.length, tracks[0] === tracks[2], tracks[0]!.endsWith("1fr)")];
  });
  assertEquals(at, wide.map((w) => [w, 3, true, true]));
});

Deno.test("under 600 px the title's track takes the room: the transport and the icons only what they hold", () => {
  given();
  const narrow = WIDTHS.filter((w) => w < CENTRED_FROM);
  assertEquals(narrow.map((w) => [w, tracksOf(cascaded(bar, "grid-template-columns", w)!)]), narrow.map((w) => [w, ["minmax(0,1fr)", "auto", "auto"]]));
});

/**
 * The least each of the bar's three tracks can be at `w`: the middle and right at their widest (an auto track
 * holds its controls), the rest to the flexible ones; two alike flexible outer tracks share it, never under
 * their minimum.
 */
function leastTracks(w: number): [number, number, number] {
  const [, middle, side] = shownGroups(w);
  const pad = cascaded(bar, "padding", w)!.split(/\s+/).map(px); // 1 to 4 values, as CSS reads them
  const [padRight, padLeft] = [pad[1] ?? pad[0], pad[3] ?? pad[1] ?? pad[0]];
  const gap = px(cascaded(bar, "gap", w));
  const inner = w - px(cascaded(bar, "left", w)) - px(cascaded(bar, "right", w)) - padLeft! - padRight! - 2 * gap;
  const [left, centre, right] = tracksOf(cascaded(bar, "grid-template-columns", w)!).map((t, i) => track(t, [0, controlsWidth(middle!, w), controlsWidth(side!, w)][i]!));
  const centreAt = centre!.max ?? controlsWidth(middle!, w);
  if (right!.max === null) {
    const outer = Math.max(left!.min, (inner - centreAt) / 2);
    return [outer, centreAt, outer];
  }
  return [Math.max(left!.min, inner - centreAt - right!.max), centreAt, right!.max];
}

Deno.test("at every width each group's controls fit the narrowest its track can be, with the bar's padding and gaps", () => {
  given();
  const at = WIDTHS.map((w) => {
    const [now, middle, side] = shownGroups(w);
    const [left, centre, right] = leastTracks(w);
    const art = now!.querySelector(".art")!;
    return [w, controlsWidth(side!, w) <= right, controlsWidth(middle!, w) <= centre, !seen(art) || px(cascaded(art, "width", w)) <= left];
  });
  assertEquals(at, WIDTHS.map((w) => [w, true, true, true]));
});

Deno.test("at every width the title keeps at least 100 px, the cover and its gap left out of its track", () => {
  given();
  const at = WIDTHS.map((w) => {
    const now = shownGroups(w)[0]!;
    const art = now.querySelector(".art")!;
    const cover = seen(art) ? px(cascaded(art, "width", w)) + px(cascaded(now, "gap", w)) : 0;
    return [w, leastTracks(w)[0] - cover >= MIN_TITLE];
  });
  assertEquals(at, WIDTHS.map((w) => [w, true]));
});

Deno.test("a narrow bar gives up Like and Listen, then Previous, then the cover, never the speaker: each is in the full player too", () => {
  given();
  const sideOf = (w: number) => elements(shownGroups(w)[2]!).filter(seen).map((c) => c.getAttribute("aria-label"));
  const prevAt = (w: number) => shownGroups(w)[1]!.querySelectorAll("[data-prev]").some(seen);
  const coverAt = (w: number) => seen(shownGroups(w)[0]!.querySelector(".art")!);
  assertEquals(
    [[320, 359, 360, 399, 400, 599].map(sideOf), sideOf(600), [399, 400].map(prevAt), [359, 360].map(coverAt)],
    [[["Mute"], ["Mute"], ["Mute"], ["Mute"], ["Mute"], ["Mute"]], ["Like Song a", "Mute", "Listen on this device"], [false, true], [false, true]],
  );
});

Deno.test("the narrow bar's speaker button keeps its label, says muted when the node is, and a press unmutes", () => {
  given({ muted: true });
  const button = shownMutes(375)[0]!;
  const painted = [button.getAttribute("aria-label"), button.getAttribute("aria-pressed"), button.disabled];
  button.click();
  const unmuted = muted.splice(0);
  given({ muted: false });
  button.click();
  assertEquals([painted, unmuted, button.getAttribute("aria-pressed"), muted], [["Mute", "true", false], [false], "false", [true]]);
});

/* ------------------------------------------------------------ Previous (#300) */

const prev = (width: number) => shownGroups(width)[1]!.querySelectorAll("[data-prev]").filter(seen);

Deno.test("from 400 px the transport has Previous beside play, named and titled Previous", () => {
  given();
  const shown = WIDTHS.filter((w) => w >= 400);
  assertEquals(shown.map((w) => [w, prev(w).map((b) => [b.getAttribute("aria-label"), b.getAttribute("title")])]), shown.map((w) => [w, [["Previous", "Previous"]]]));
});

Deno.test("Previous more than 3 s into the playing track seeks it to 0:00 exactly, naming it as the node does", () => {
  given({ position_ms: 3_500 });
  prev(400)[0]!.click();
  assertEquals([seeks, toastSays()], [[{ to_ms: 0, placement: "free", hash: A }], ""]);
});

Deno.test("Previous more than 3 s into the paused track seeks it to 0:00 too", () => {
  given({ state: "paused", position_ms: 120_000 });
  prev(1440)[0]!.click();
  assertEquals(seeks, [{ to_ms: 0, placement: "free", hash: A }]);
});

Deno.test("Previous more than 3 s into a recording seeks it by the node's own name for it", () => {
  given({ now: { recording: UUID }, position_ms: 60_000 });
  prev(400)[0]!.click();
  assertEquals(seeks, [{ to_ms: 0, placement: "free", hash: { recording: UUID } }]);
});

Deno.test("Previous in the first 3 s seeks nothing and says the previous track is not there yet", () => {
  given({ state: "paused", position_ms: 3_000 });
  prev(400)[0]!.click();
  assertEquals([seeks, toastSays()], [[], "No previous track yet: playback can't go back a track"]);
});

Deno.test("Previous before the node has said where the track is restarts it: no position is not the first 3 s (#250)", () => {
  // A track just loaded, or one with no output to play it (stage2 without speakers): no position has come.
  const fresh = "sha256:" + "f".repeat(64);
  given({ now: fresh, position_ms: undefined });
  prev(400)[0]!.click();
  assertEquals([seeks, toastSays()], [[{ to_ms: 0, placement: "free", hash: fresh }], ""]);
});

Deno.test("with nothing playing Previous is disabled and sends nothing", () => {
  given({ state: "idle", now: null, queue: [A] });
  const button = prev(400)[0]!;
  button.click();
  assertEquals([button.disabled, seeks, toastSays()], [true, [], ""]);
});

Deno.test("offline Previous is disabled and sends nothing", () => {
  given({ offline: true });
  const button = prev(400)[0]!;
  button.click();
  assertEquals([button.disabled, seeks], [true, []]);
});

Deno.test("online and playing, Previous is enabled", () => {
  given();
  assertEquals(prev(400)[0]!.disabled, false);
});

/// <reference lib="deno.ns" />
// Deno.test's types; deno.json leaves deno.ns out so browser code can't use Deno
// The shared track row on utsikt (#274, S1): trackRow.ts draws a track as lists.js's DOM row does. The
// parity tests draw the same tracks both ways on one in-memory page (fakeBrowser.ts): lists.js's rows
// through trackList.js, as Up next and the library draw them today, and trackRow.ts's through utsikt's
// renderer. Tags, classes, data-* and aria-* (and every other attribute but the inline style) must be
// the same, but for the two approved differences: a cell that does not fit is left out, not hidden, and
// a busy quick button is dimmed by the CSS (aria-busy), not by an inline opacity. And one utsikt asks for:
// its buttons say type="button", which a button outside a form (every row's) already is.
import { Browser, type El, install } from "./fakeBrowser.ts";
import { FakeElement, FakeText } from "./ui/dom.ts";
import { assertEquals, fakeNode, settle } from "./fakeNode.ts";
import { renderer } from "../static/js/ui/reconcile.ts";
import type { ApiTrack } from "../types/api.d.ts";

const doc = new Browser();
install(doc);
// trackList.js measures its wrapper when a ResizeObserver says it changed: the test sets the width and says so.
const resized: (() => void)[] = [];
(globalThis as Record<string, unknown>).ResizeObserver = class {
  constructor(changed: () => void) {
    resized.push(changed);
  }
  observe() {}
  disconnect() {}
};
doc.body.append(doc.el("div", { id: "overlays" }), doc.el("div", { id: "toast" }, doc.el("span", { id: "toast-msg" }), doc.el("button", { id: "toast-act" })));

const core = await import("../static/js/core.js");
const { trackList } = await import("../static/js/trackList.js");
const { PAGE_KEYS, ROW_KEYS } = await import("../static/js/lists.js");
const { columnsFor, visibleColumns, actionsPxFor, isCompact } = await import("../static/js/trackListLogic.js");
const { trackRow, rowIn, stableRow, swipeBegan, unavailableIn } = await import("../static/js/trackRow.ts");
const { listInitial, listUpdate } = await import("../static/js/trackListView.ts");

/** The keys a list of `items` gives its rows, read from the rows of a list model (trackListView.ts) that draws them all. */
function rowKeys(items: readonly (string | { token: string; reason: string })[]): string[] {
  const kind = { listId: "playlist", sub: "artist", number: "line", end: "none", markCurrent: false, quick: { label: "Queue last", icon: "plus", dir: "right", does: "queue-last" }, order: { kind: "own", reorder: false }, scrolls: "page", previews: false, tool: null } as const;
  const source = { items, player: IDLE, tracks: core.store.tracks, macros: [], notation: "camelot", sort: { by: "added", dir: "desc" } as const, now: 0 };
  const all = listUpdate(listInitial(source, {}, kind, 16), { type: "seen", top: 0, height: 60 * items.length }).state;
  return all.rows.map((r) => r.key);
}
type RowIn = import("../static/js/trackRow.ts").RowIn;
type ListCtx = import("../static/js/trackRow.ts").ListCtx;
type RowAct = import("../static/js/trackRow.ts").RowAct;
type RowHow = import("../static/js/trackRow.ts").RowHow;
type RowPlayer = import("../static/js/trackRow.ts").RowPlayer;

const A = "sha256:a", B = "sha256:b", C = "sha256:c";
const track = (hash: string, more: Partial<ApiTrack>): ApiTrack => ({
  hash,
  title: null,
  artist: null,
  album: null,
  track_number: null,
  disc: null,
  bpm: null,
  key: null,
  energy: null,
  duration_secs: null,
  added: null,
  cover_url: null,
  spectrum_url: null,
  marks: [],
  ...more,
});
// Every fact on A, none on B; C has marks but no cover.
core.store.tracks.set(A, track(A, { title: "Alpha", artist: "Ann", album: "First", bpm: 124, key: { musical: "Am", camelot: "8A", open_key: "1m" }, energy: 7, duration_secs: 245, added: "2026-01-02T03:04:05Z", cover_url: "/covers/aa", marks: ["liked", "banger"] }));
core.store.tracks.set(B, track(B, {}));
core.store.tracks.set(C, track(C, { title: "Gamma", artist: "Cid", album: "Third", bpm: 98.5, energy: 3, marks: ["warmup"] }));
(core.store as { macros: string[] }).macros = ["banger", "warmup"];
const IDLE: RowPlayer = { state: "idle", now: null, queue: [], output: null, muted: null, preview: null };
const PREVIEWING_A: RowPlayer = { ...IDLE, state: "playing", now: A, preview: { back_to: null, back_at_ms: null, back_transport: null } };
const PLAYING_C: RowPlayer = { ...IDLE, state: "playing", now: C };

/** A playlist line the library could not resolve: lists.js's `{ kind: "unresolved" }`. */
interface Line {
  token: string;
  reason: string;
}

/** How a list is drawn: its preset, its width (0: not measured), and the trackList options that matter to a row. */
interface Case {
  name: string;
  listId: string;
  px: number;
  player: RowPlayer;
  /** The rows: a track's hash, or an unavailable line. */
  hashes: (string | Line)[];
  /** The text each row's end cell shows (Recently played's played-at), as trackList's `end` draws it. */
  end?: string;
  reorder?: { enabled: boolean; hint: string };
  previews?: boolean;
  sub?: "artist" | "album";
  markCurrent?: boolean;
  quick?: { label: string; icon: string; dir: "left" | "right" };
  /** The row (by index) whose Queue next is pressed and still waits for its answer. */
  busyNext?: number;
}

const QUEUE_QUICK = { label: "Remove", icon: "trash", dir: "left" } as const;
const DEFAULT_QUICK = { label: "Queue last", icon: "plus", dir: "right" } as const;

const CASES: Case[] = [
  { name: "the library, wide, idle", listId: "library", px: 0, player: IDLE, hashes: [A, B, C] },
  { name: "the library, wide but too narrow for some columns", listId: "library", px: 700, player: IDLE, hashes: [A, B, C] },
  { name: "the library, compact", listId: "library", px: 360, player: IDLE, hashes: [A, B, C] },
  { name: "the library while C plays (the current row)", listId: "library", px: 0, player: PLAYING_C, hashes: [A, C] },
  { name: "a playlist, numbered, by album", listId: "playlist", px: 0, player: PLAYING_C, hashes: [C, A, B], sub: "album" },
  { name: "Up next, reorderable, a track twice", listId: "queue", px: 0, player: IDLE, hashes: [A, B, A], reorder: { enabled: true, hint: "Reordering is off while filtered" }, markCurrent: false, quick: QUEUE_QUICK },
  { name: "Up next, not reorderable (filtered)", listId: "queue", px: 0, player: IDLE, hashes: [C, A], reorder: { enabled: false, hint: "Reordering is off while filtered" }, markCurrent: false, quick: QUEUE_QUICK },
  { name: "Up next, compact, while A previews", listId: "queue", px: 360, player: PREVIEWING_A, hashes: [A, C], reorder: { enabled: true, hint: "" }, markCurrent: false, quick: QUEUE_QUICK },
  { name: "the workbench's preview rows, A previewing", listId: "wb-lib", px: 0, player: PREVIEWING_A, hashes: [A, B, C], previews: true },
  { name: "the workbench's preview rows, A's preview paused", listId: "wb-lib", px: 0, player: { ...PREVIEWING_A, state: "paused" }, hashes: [A, C], previews: true },
  { name: "the library with a busy Queue next on B", listId: "library", px: 0, player: IDLE, hashes: [A, B, C], busyNext: 1 },
  { name: "Recently played, with when each was played, while C plays", listId: "history", px: 0, player: PLAYING_C, hashes: [C, A], markCurrent: false, end: "5 min ago" },
  { name: "Recently played, compact", listId: "history", px: 360, player: IDLE, hashes: [A, B], markCurrent: false, end: "2 h ago" },
  { name: "a playlist with an unavailable line", listId: "playlist", px: 0, player: IDLE, hashes: [A, { token: "t1", reason: "Not in the library" }, C], sub: "album" },
  { name: "a playlist with an unavailable line, too narrow for some columns", listId: "playlist", px: 700, player: IDLE, hashes: [A, { token: "t1", reason: "Not in the library" }], sub: "album" },
  { name: "an unavailable line with an end cell", listId: "playlist", px: 0, player: IDLE, hashes: [A, { token: "t2", reason: "Gone" }], end: "just now" },
];

const QUEUE = "POST /api/queue";

/** lists.js's rows for `c`, drawn by trackList.js as the console draws them today. */
async function domRows(c: Case): Promise<El[]> {
  core.store.player = { ...core.store.player, ...c.player } as typeof core.store.player;
  const box = doc.el("div");
  doc.body.append(box);
  const rows = c.hashes.map((h, at) => (typeof h === "string" ? { ...core.store.tracks.get(h)!, at } : { kind: "unresolved", at, ...h }));
  resized.length = 0;
  trackList(box, rows, {
    listId: c.listId,
    storage: { get: () => null, set() {} },
    sub: c.sub,
    markCurrent: c.markCurrent,
    previews: c.previews,
    quick: c.quick && { ...c.quick, run() {} },
    number: (t: { at: number }) => t.at + 1,
    reorder: c.reorder && { enabled: () => c.reorder!.enabled, disabledHint: c.reorder.hint, onMove() {} },
    end: c.end === undefined ? undefined : () => [core.h("span", { class: "sub played-at", text: c.end })],
  });
  const wrap = box.querySelector(".tlist")!;
  if (c.px) {
    Object.defineProperty(wrap, "clientWidth", { get: () => c.px });
    resized.forEach((r) => r());
    doc.animate();
  }
  if (c.busyNext !== undefined) {
    const button = box.querySelectorAll(".trow")[c.busyNext]!.querySelectorAll(".qa")[1]!;
    assertEquals(button.getAttribute("aria-label"), "Queue next");
    button.click();
    await settle();
  }
  return box.querySelector("ul.trows")!.children.filter((n): n is El => n instanceof FakeElement && n.tag === "li") as El[];
}

/** The context trackRow.ts gets for `c`: the columns that fit, as trackList.js measures them. */
function ctxOf(c: Case, tool: ListCtx["tool"] = null): ListCtx {
  const all = columnsFor(c.listId);
  const opts = { handle: !!c.reorder, actionsPx: actionsPxFor(c.end !== undefined) };
  const shown = !c.px || isCompact(c.px) ? all : visibleColumns(all, c.px, {}, opts);
  return {
    columns: shown.map((col: { id: string }) => col.id),
    compact: isCompact(c.px),
    reorder: c.reorder ?? null,
    previews: !!c.previews,
    tool,
    quick: c.quick ?? DEFAULT_QUICK,
    macros: core.store.macros,
    dragging: false,
    swipe: null,
  };
}

/** trackRow.ts's rows for `c`, drawn by utsikt into a ul.trows. */
function viewRows(c: Case, tool: ListCtx["tool"] = null): { lis: El[]; rows: RowIn[]; acts: RowAct[] } {
  const player = c.player;
  const keys = rowKeys(c.hashes.map((h) => (typeof h === "string" ? h : "~" + h.token)));
  const rows = c.hashes.map((h, at): RowIn => {
    const how: RowHow = {
      sub: c.sub ?? "artist",
      markCurrent: c.markCurrent ?? true,
      number: String(at + 1),
      end: c.end ?? "",
      last: at === c.hashes.length - 1,
      tabStop: at === 0,
      focusAsk: null,
      open: false,
      busy: at === c.busyNext ? ["next"] : [],
      coverFailed: false,
      swipe: null,
      dragging: false,
      drop: false,
    };
    if (typeof h !== "string") return unavailableIn(h, keys[at]!, at, how);
    return rowIn({ ...core.store.tracks.get(h)!, at }, keys[at]!, at, how, player, core.store.tracks.get(h));
  });
  const ul = doc.el("ul", { class: "trows" });
  doc.body.append(ul);
  const acts: RowAct[] = [];
  const ctx = ctxOf(c, tool);
  renderer<RowAct>(ul, doc, (a) => acts.push(a))(rows.map((r, i) => trackRow(r, ctx, { at: i + 1, of: rows.length })));
  return { lis: ul.querySelectorAll("li"), rows, acts };
}

/** An element as the tests compare it: tag, attributes but the inline style (classes as a set), custom properties, own text, children. */
interface Shape {
  tag: string;
  attrs: Record<string, string>;
  props: Record<string, string>;
  text: string;
  kids: Shape[];
}

function shape(e: FakeElement): Shape {
  const attrs: Record<string, string> = {};
  for (const [k, v] of [...e.attributes].sort(([a], [b]) => a.localeCompare(b))) {
    if (k === "style") continue;
    attrs[k] = k === "class" ? v.split(" ").filter(Boolean).sort().join(" ") : v;
  }
  const props = Object.fromEntries([...e.style.properties].sort(([a], [b]) => a.localeCompare(b)));
  const text = e.children.filter((n): n is FakeText => n instanceof FakeText).map((t) => t.data).join("");
  const kids = e.children.filter((n): n is FakeElement => n instanceof FakeElement).map(shape);
  return { tag: e.tag, attrs, props, text, kids };
}

/**
 * The DOM row's shape with what the differences change: hidden cells left out, a button's type said
 * (utsikt requires it), and the page keys among the row's keys, since an utsikt row moves the focus a
 * page on PageUp and PageDown where a DOM row leaves them to the browser (#274 S3.2); a preview row leaves
 * them too (`data-previews`, #274 S4.2), to the preview timeline. The busy button's
 * inline opacity is not in a shape: inlineStyles checks it.
 */
function approved(e: FakeElement): Shape | null {
  if (e.getAttribute("hidden") !== null && e.getAttribute("data-col") !== null) return null;
  const s = shape(e);
  const keys = s.attrs["aria-keyshortcuts"];
  const paged = keys === undefined || s.attrs["data-previews"] !== undefined ? s.attrs : { ...s.attrs, "aria-keyshortcuts": keys.replace(ROW_KEYS, ROW_KEYS + " " + PAGE_KEYS) };
  const attrs = e.tag === "button" ? Object.fromEntries(Object.entries({ ...paged, type: "button" }).sort(([a], [b]) => a.localeCompare(b))) : paged;
  return { ...s, attrs, kids: e.children.filter((n): n is FakeElement => n instanceof FakeElement).map(approved).filter((k): k is Shape => k !== null) };
}

/**
 * The utsikt li's shape without its place among the rows the list shows (aria-posinset, aria-setsize), which the DOM
 * li doesn't say: a third approved difference, checked by itself below.
 */
function unplaced(s: Shape): Shape {
  const { "aria-posinset": _at, "aria-setsize": _of, ...attrs } = s.attrs;
  return { ...s, attrs };
}

/** Where two lists of shapes differ, as "path: utsikt | dom" lines; none when they are the same. */
function differences(view: (Shape | null)[], dom: (Shape | null)[], at = ""): string[] {
  const out: string[] = [];
  for (let i = 0; i < Math.max(view.length, dom.length); i++) {
    const [a, b] = [view[i], dom[i]];
    const here = at + "/" + (a?.tag ?? b?.tag) + "[" + i + "]";
    if (!a || !b || a.tag !== b.tag) {
      out.push(here + ": " + (a ? a.tag : "none") + " | " + (b ? b.tag : "none"));
      continue;
    }
    for (const k of new Set([...Object.keys(a.attrs), ...Object.keys(b.attrs)])) {
      if (a.attrs[k] !== b.attrs[k]) out.push(here + " " + k + ": " + a.attrs[k] + " | " + b.attrs[k]);
    }
    if (JSON.stringify(a.props) !== JSON.stringify(b.props)) out.push(here + " style: " + JSON.stringify(a.props) + " | " + JSON.stringify(b.props));
    if (a.text !== b.text) out.push(here + " text: " + a.text + " | " + b.text);
    out.push(...differences(a.kids, b.kids, here));
  }
  return out;
}

/** The inline styles a DOM row carries: the CSS gives the utsikt row the same (app.css). */
const inlineStyles = (e: FakeElement): string[] => [
  ...(e.getAttribute("style") ? [e.tag + (e.getAttribute("data-col") ? "[" + e.getAttribute("data-col") + "]" : "") + " " + e.getAttribute("style")] : []),
  ...(e as El).style.opacity ? [e.tag + "." + e.getAttribute("class") + " opacity " + (e as El).style.opacity] : [],
  ...e.children.filter((n): n is FakeElement => n instanceof FakeElement).flatMap(inlineStyles),
];

for (const c of CASES) {
  Deno.test("trackRow parity: " + c.name, async () => {
    const node = fakeNode({}, [QUEUE]);
    try {
      const dom = await domRows(c);
      const { lis } = viewRows(c);
      assertEquals(lis.length, c.hashes.length);
      assertEquals(differences(lis.map((li) => unplaced(shape(li))), dom.map(approved)), []);
      // What the utsikt row has no inline style for: the li's position and the title cell's min-width are
      // app.css rules, and the busy quick button's dimming is `.qa[aria-busy="true"]`.
      for (const li of lis) assertEquals(li.all("*").filter((e) => e.getAttribute("style") !== null).map((e) => e.tag), []);
      const styles = new Set(dom.flatMap(inlineStyles));
      const expected = new Set(["li position:relative", "div[title] min-width:0", ...(c.busyNext === undefined ? [] : ["button.qa opacity .55"])]);
      assertEquals([...styles].sort(), [...expected].sort());
    } finally {
      node.restore();
      core.resetQueueGuard();
    }
  });
}

Deno.test("trackRow parity: a busy quick button is aria-busy and aria-disabled both ways", async () => {
  const c = CASES.find((x) => x.busyNext !== undefined)!;
  const node = fakeNode({}, [QUEUE]);
  try {
    const dom = await domRows(c);
    const { lis } = viewRows(c);
    const busy = (li: El) => li.querySelectorAll(".qa").map((b) => [b.getAttribute("aria-label"), b.getAttribute("aria-busy"), b.getAttribute("aria-disabled")]);
    const want = [["Play now", null, null], ["Queue next", "true", "true"], ["Queue last", null, null]];
    assertEquals([busy(dom[1]!), busy(lis[1]!)], [want, want]);
  } finally {
    node.restore();
    core.resetQueueGuard();
  }
});

Deno.test("trackRow parity: the cells that do not fit are hidden in the DOM row and left out of the utsikt row", async () => {
  const c = CASES[1]!;
  const dom = await domRows(c);
  const { lis } = viewRows(c);
  const cols = (li: El) => li.querySelectorAll("[data-col]").map((e) => e.getAttribute("data-col") + (e.hidden ? " hidden" : ""));
  const hidden = cols(dom[0]!).filter((x) => x.endsWith(" hidden"));
  assertEquals(hidden.length > 0, true); // the case is narrow enough to hide something
  assertEquals(cols(lis[0]!), cols(dom[0]!).filter((x) => !x.endsWith(" hidden")));
});

/* ------------------------------------------------------------ what the utsikt row gives */

const LIB: Case = CASES[0]!;

function drawn(c: Case = LIB) {
  const out = viewRows(c);
  const row = (i: number) => out.lis[i]!.querySelector(".trow")!;
  return { ...out, row };
}

Deno.test("trackRow: rows are keyed hash#nth, so a track twice has two keys", () => {
  assertEquals(rowKeys([A, B, A, A]), [A + "#0", B + "#0", A + "#1", A + "#2"]);
});

Deno.test("trackRow: a click on the row opens its menu, at the more button when wide and at the row when compact", () => {
  const wide = drawn();
  wide.row(0).click();
  const compact = drawn(CASES[2]);
  compact.row(0).click();
  assertEquals([...wide.acts, ...compact.acts], [{ type: "row-open", key: A + "#0", anchor: "more" }, { type: "row-open", key: A + "#0", anchor: "row" }]);
});

Deno.test("trackRow: the buttons give their own action and not the row's", () => {
  const { row, acts } = drawn();
  const r = row(0);
  for (const b of r.querySelectorAll("button")) b.click();
  assertEquals(acts, [
    { type: "row-quick", key: A + "#0", quick: "now" },
    { type: "row-quick", key: A + "#0", quick: "next" },
    { type: "row-quick", key: A + "#0", quick: "last" },
    { type: "row-like", key: A + "#0" },
    { type: "row-open", key: A + "#0", anchor: "more" },
  ]);
});

Deno.test("trackRow: a busy quick button gives nothing, as the DOM row's gate ignores a click while it runs", () => {
  const { row, acts } = drawn(CASES.find((x) => x.busyNext !== undefined));
  row(1).querySelectorAll(".qa")[1]!.click();
  assertEquals(acts, []);
});

Deno.test("trackRow: a preview row previews on a click, and its play/pause button does the same", () => {
  const { row, acts } = drawn(CASES[8]);
  row(1).click();
  row(0).querySelector(".pv-btn")!.click();
  assertEquals(acts, [{ type: "row-preview", key: B + "#0" }, { type: "row-preview", key: A + "#0" }]);
});

Deno.test("trackRow: a key the row takes gives rowKeyAction's answer, and the browser's default is stopped", () => {
  const { row, acts } = drawn(CASES[5]);
  row(1).focus();
  const shift = doc.press("N", { shiftKey: true });
  const alt = doc.press("ArrowUp", { altKey: true });
  const other = doc.press("x");
  assertEquals(acts.filter((a) => a.type !== "row-focus"), [
    { type: "row-key", key: B + "#0", act: { type: "queue", which: "next" } },
    { type: "row-key", key: B + "#0", act: { type: "move", to: 0 } },
  ]);
  assertEquals([shift.defaultPrevented, alt.defaultPrevented, other.defaultPrevented], [true, true, false]);
});

Deno.test("trackRow: Up/Down, j/k, Home/End and g/G give a step from the row, on it or on a button in it, and stop the default", () => {
  const { row, acts } = drawn(CASES[5]);
  row(1).focus();
  const keys = [["ArrowDown"], ["ArrowUp"], ["j"], ["k"], ["Home"], ["End"], ["g"], ["G", { shiftKey: true }]] as const;
  const pressed = keys.map(([k, held]) => doc.press(k, held));
  row(1).querySelector(".heart-btn")!.focus();
  const onButton = doc.press("ArrowDown");
  const shifted = doc.press("ArrowDown", { shiftKey: true });
  assertEquals(acts.filter((a) => a.type !== "row-focus").map((a) => (a as { by: unknown }).by), [1, -1, 1, -1, "first", "last", "first", "last", 1]);
  assertEquals(acts.filter((a) => a.type === "row-step").every((a) => a.key === B + "#0"), true);
  assertEquals([pressed.every((e) => e.defaultPrevented), onButton.defaultPrevented, shifted.defaultPrevented], [true, true, false]);
});

Deno.test("trackRow: Alt+Up on the first row and Alt+Down on the last give nothing and keep the browser's default", () => {
  const { row, acts } = drawn(CASES[5]);
  row(0).focus();
  const up = doc.press("ArrowUp", { altKey: true });
  row(2).focus();
  const down = doc.press("ArrowDown", { altKey: true });
  assertEquals(acts.filter((a) => a.type !== "row-focus"), []);
  assertEquals([up.defaultPrevented, down.defaultPrevented], [false, false]);
});

Deno.test("trackRow: with room, Alt+Up and Alt+Down move the row and stop the default", () => {
  const { row, acts } = drawn(CASES[5]);
  row(0).focus();
  const down = doc.press("ArrowDown", { altKey: true });
  row(2).focus();
  const up = doc.press("ArrowUp", { altKey: true });
  assertEquals(acts.filter((a) => a.type !== "row-focus"), [
    { type: "row-key", key: A + "#0", act: { type: "move", to: 1 } },
    { type: "row-key", key: A + "#1", act: { type: "move", to: 1 } },
  ]);
  assertEquals([down.defaultPrevented, up.defaultPrevented], [true, true]);
});

Deno.test("trackRow: the focus coming into a row says which, so the list can make it the Tab stop", () => {
  const { row, acts } = drawn();
  row(2).focus();
  row(2).querySelector(".more-btn")!.focus();
  assertEquals(acts, [{ type: "row-focus", key: C + "#0" }, { type: "row-focus", key: C + "#0" }]);
});

Deno.test("trackRow: a cover that fails to load says so, and the row then draws the placeholder", () => {
  const { lis, acts } = drawn();
  lis[0]!.querySelector("img")!.fire("error");
  assertEquals(acts, [{ type: "row-cover-failed", key: A + "#0" }]);
});

/* ------------------------------------------------------------ RowIn: plain and stable */

const how: RowHow = { sub: "artist", markCurrent: true, number: "1", end: "", last: true, tabStop: true, focusAsk: null, open: false, busy: [], coverFailed: false, swipe: null, dragging: false, drop: false };
const inOf = (hash: string, player: RowPlayer = IDLE, more: Partial<RowHow> = {}) =>
  rowIn({ ...core.store.tracks.get(hash)!, at: 0 }, hash + "#0", 0, { ...how, ...more }, player, core.store.tracks.get(hash));

/** Whether `x` is plain data all the way down: no function, no class instance, frozen. */
function plain(x: unknown): boolean {
  if (x === null || ["string", "number", "boolean"].includes(typeof x)) return true;
  if (typeof x !== "object" || !Object.isFrozen(x)) return false;
  if (!Array.isArray(x) && Object.getPrototypeOf(x) !== Object.prototype) return false;
  return Object.values(x as object).every(plain);
}

Deno.test("RowIn: plain frozen data, with no function in it, the same for the same track and player", () => {
  const a = inOf(A, PREVIEWING_A);
  assertEquals(plain(a), true);
  assertEquals(a, inOf(A, PREVIEWING_A));
});

Deno.test("RowIn: stableRow keeps the row object of the last draw while nothing in it changed", () => {
  const before = inOf(A);
  assertEquals(stableRow(before, inOf(A)) === before, true);
  assertEquals(stableRow(undefined, before) === before, true);
  for (const changed of [inOf(A, PREVIEWING_A), inOf(A, IDLE, { busy: ["now"] }), inOf(A, IDLE, { tabStop: false }), inOf(A, IDLE, { open: true }), inOf(A, IDLE, { coverFailed: true }), inOf(A, IDLE, { swipe: { dx: 40, armed: false } }), inOf(A, IDLE, { dragging: true })]) {
    const next = stableRow(before, changed);
    assertEquals([next === before, next === changed], [false, true]);
  }
});

Deno.test("RowIn: a new mark or energy in the catalogue makes a new row; the marks are the catalogue's", () => {
  const before = inOf(C);
  const t = core.store.tracks.get(C)!;
  core.store.tracks.set(C, { ...t, marks: ["warmup", "liked"], energy: 9 });
  try {
    const after = stableRow(before, inOf(C));
    assertEquals([after === before, after.marks, after.cells.energy], [false, ["warmup", "liked"], "9"]);
  } finally {
    core.store.tracks.set(C, t);
  }
});

/* ------------------------------------------------------------ gestures come from the state (the gesture slice wires them) */

/** A row of A drawn with `more` in its RowHow and `ctx` over the library's context, and a redraw with other RowHow. */
function one(more: Partial<RowHow>, ctx: Partial<ListCtx> = {}) {
  const ul = doc.el("ul", { class: "trows" });
  doc.body.append(ul);
  const acts: RowAct[] = [];
  const draw = renderer<RowAct>(ul, doc, (a) => acts.push(a));
  const drawWith = (m: Partial<RowHow>) => draw([trackRow(inOf(A, IDLE, m), { ...ctxOf(LIB), ...ctx }, { at: 1, of: 1 })]);
  drawWith(more);
  return { li: ul.querySelector("li")!, acts, draw: drawWith };
}

Deno.test("trackRow: a swipe in the state moves the row by --swipe-dx, signed by its direction, and arms the hint", () => {
  const right = one({ swipe: { dx: 40, armed: false } });
  const left = one({ swipe: { dx: 120, armed: true } }, { quick: QUEUE_QUICK });
  const at = (li: El) => [li.querySelector(".trow")!.style.getPropertyValue("--swipe-dx"), li.querySelector(".swipe")!.getAttribute("class")];
  assertEquals([at(right.li), at(left.li)], [["40px", "swipe"], ["-120px", "swipe left armed"]]);
  right.draw({ swipe: null });
  assertEquals(at(right.li), ["", "swipe"]);
});

Deno.test("trackRow: under the list's swipe a touch moving past the slop, on a button too, is taken and captured by the row; within it, or a mouse, gives nothing", () => {
  const key = A + "#0";
  const touch = (x: number) => ({ pointerType: "touch" as const, pointerId: 3, clientX: x, clientY: 5 });
  const r = one({}, { swipe: swipeBegan(3, 300, 5), quick: QUEUE_QUICK });
  const row = r.li.querySelector(".trow")!;
  const more = row.querySelectorAll(".more-btn").at(-1)!; // the menu button
  more.pointer("pointerdown", touch(300));
  more.pointer("pointermove", touch(295)); // within the slop: the button keeps the finger
  const within = [more.captured, row.captured];
  more.pointer("pointermove", touch(280));
  const past = [more.captured, row.captured];
  more.pointer("pointerup", touch(280));
  row.pointer("pointerdown", { pointerType: "mouse", pointerId: 4, clientX: 300 });
  row.pointer("pointermove", { pointerType: "mouse", pointerId: 4, clientX: 100 });
  row.pointer("pointerup", { pointerType: "mouse", pointerId: 4, clientX: 100 });
  assertEquals([within, past], [[3, null], [null, 3]]);
  assertEquals(r.acts.filter((a) => a.type.startsWith("row-swipe")), [{ type: "row-swipe-moved", key, pointerId: 3, x: 280, y: 5 }]);
});

Deno.test("trackRow: with no swipe under way, a row's touch moves give nothing", () => {
  const r = one({});
  const row = r.li.querySelector(".trow")!;
  row.pointer("pointerdown", { pointerType: "touch", pointerId: 3, clientX: 300 });
  row.pointer("pointermove", { pointerType: "touch", pointerId: 3, clientX: 100 });
  assertEquals([r.acts.filter((a) => a.type.startsWith("row-swipe")), row.captured], [[], 3]); // the browser's own capture of a touch
  row.pointer("pointerup", { pointerType: "touch", pointerId: 3, clientX: 100 });
});

Deno.test("trackRow: an open row is selected, and its menu's anchor is marked: the more button when wide, the row when compact", () => {
  const anchors = (li: El) => [li.querySelector(".trow")!.getAttribute("class"), li.querySelectorAll(".more-btn").at(-1)!.getAttribute("class")];
  const wide = one({ open: true });
  const compact = one({ open: true }, { compact: true });
  assertEquals([anchors(wide.li), anchors(compact.li)], [
    ["trow sel", "icon-btn more-btn opening"],
    ["trow sel opening", "icon-btn more-btn"],
  ]);
  wide.draw({ open: false });
  assertEquals(anchors(wide.li), ["trow", "icon-btn more-btn"]);
});

Deno.test("trackRow: a main-button press on an enabled handle begins a drag and captures the pointer; none while one is under way, or on an off handle", () => {
  const reorder = (enabled: boolean) => ({ reorder: { enabled, hint: "off" } });
  const press = (ctx: Partial<ListCtx>, button = 0) => {
    const r = one({}, ctx);
    const handle = r.li.querySelector(".handle")!;
    handle.pointer("pointerdown", { pointerId: 4, clientY: 12, button });
    const captured = handle.captured;
    handle.pointer("pointerup", { pointerId: 4, clientY: 12, button });
    return [captured, r.acts.filter((a) => a.type.startsWith("row-drag")).map((a) => a.type)];
  };
  assertEquals([press(reorder(true)), press({ ...reorder(true), dragging: true }), press(reorder(false)), press(reorder(true), 2)], [
    [4, ["row-drag-began", "row-drag-ended", "row-drag-dropped"]],
    [null, ["row-drag-ended"]], // its end is heard at every handle; the page ends only its own drag
    [null, ["row-drag-ended"]],
    [null, ["row-drag-ended"]],
  ]);
});

Deno.test("trackRow: a drag in the state marks the row being dragged", () => {
  const r = one({ dragging: true });
  assertEquals(r.li.getAttribute("class"), "dragging");
  r.draw({ dragging: false });
  assertEquals(r.li.getAttribute("class"), null);
});

Deno.test("trackRow: a row watches nothing: a change of its size gives no action (a drag reads the rows' heights as it begins, upNext.ts)", () => {
  const r = one({ dragging: true });
  doc.resize(r.li, { width: 600, height: 52 });
  assertEquals(r.acts, []);
});

/* ------------------------------------------------------------ the row's place, unavailable lines (#274 S3.1) */

Deno.test("trackRow: the li says its place among the rows the list shows, from 1; a longer list changes it on the li alone, drawing no row's content", () => {
  const ul = doc.el("ul", { class: "trows" });
  doc.body.append(ul);
  const draw = renderer<RowAct>(ul, doc, () => {});
  const rows = [inOf(A), inOf(C)];
  const ctx = ctxOf(LIB);
  draw(rows.map((r, i) => trackRow(r, ctx, { at: i + 1, of: 2 })));
  const placed = () => ul.querySelectorAll("li").map((li) => [li.getAttribute("aria-posinset"), li.getAttribute("aria-setsize")]);
  const was = placed();
  let inside = 0;
  const watch = { target: ul, changed: (node: FakeElement) => void (node.tag !== "li" && inside++) };
  doc.recorders.add(watch);
  try {
    draw(rows.map((r, i) => trackRow(r, ctx, { at: i + 1, of: 3 })));
  } finally {
    doc.recorders.delete(watch);
  }
  assertEquals([was, placed(), inside], [[["1", "2"], ["2", "2"]], [["1", "3"], ["2", "3"]], 0]);
});

/** An unavailable line drawn alone, with `end` as its end cell's text, and what it gives. */
function line(end: string, tool: ListCtx["tool"] = null) {
  const ul = doc.el("ul", { class: "trows" });
  doc.body.append(ul);
  const acts: RowAct[] = [];
  const r = unavailableIn({ token: "t9", reason: "Not in the library" }, "~t9#0", 4, { ...how, end, number: "5" });
  renderer<RowAct>(ul, doc, (a) => acts.push(a))([trackRow(r, ctxOf(CASES[4]!, tool), { at: 5, of: 9 })]);
  return { li: ul.querySelector("li")!, row: ul.querySelector(".trow")!, acts };
}

Deno.test("trackRow: an unavailable line with no end cell has no tabindex and gives nothing, a click or the focus", () => {
  const { li, row, acts } = line("");
  row.click();
  row.focus();
  assertEquals([li.getAttribute("data-at"), row.getAttribute("tabindex"), row.getAttribute("data-token"), row.getAttribute("aria-keyshortcuts"), acts], ["4", null, "t9", null, []]);
});

Deno.test("trackRow: an unavailable line with an end cell takes the focus, says so, and steps from it; it opens no menu", () => {
  const { row, acts } = line("just now");
  row.click();
  row.focus();
  const down = doc.press("ArrowDown");
  const open = doc.press("Enter");
  assertEquals([row.getAttribute("tabindex"), row.querySelector(".played-at")!.textContent, down.defaultPrevented, open.defaultPrevented], ["0", "just now", true, false]);
  assertEquals(acts, [{ type: "row-focus", key: "~t9#0" }, { type: "row-step", key: "~t9#0", by: 1 }]);
});

/* ------------------------------------------------------------ preview rows and the tool (#274 S4.2) */

Deno.test("trackRow: a preview row says so (data-previews) and leaves PageUp and PageDown to the page; Shift+Up/Down previews a step, and Space is not the row's", () => {
  const c = CASES.find((x) => x.previews)!;
  const { row, acts } = drawn(c);
  row(1).focus();
  const pressed = [doc.press("PageDown"), doc.press("PageUp"), doc.press(" "), doc.press("ArrowDown", { shiftKey: true }), doc.press("ArrowDown")];
  assertEquals([row(1).getAttribute("data-previews"), row(1).getAttribute("aria-keyshortcuts")!.includes("Page"), row(1).getAttribute("aria-haspopup")], ["", false, null]);
  assertEquals(pressed.map((e) => e.defaultPrevented), [false, false, false, true, true]);
  assertEquals(acts.filter((a) => a.type !== "row-focus"), [
    { type: "row-key", key: B + "#0", act: { type: "preview-step", step: 1 } },
    { type: "row-step", key: B + "#0", by: 1 },
  ]);
  // A row that doesn't preview takes the page keys, and isn't a preview row.
  const plain = drawn();
  plain.row(1).focus();
  assertEquals([plain.row(1).getAttribute("data-previews"), doc.press("PageDown").defaultPrevented], [null, true]);
});

Deno.test("trackRow: a list's tool is the first button of the actions cell, says what it does to the track, and gives the row's tool action", () => {
  const out = viewRows(LIB, { icon: "plus", label: "Add", key: null, lines: false });
  const end = out.lis[0]!.querySelector('[data-col="actions"]')!;
  const tool = end.querySelectorAll("button")[0]!;
  tool.click();
  assertEquals([tool.getAttribute("aria-label"), tool.getAttribute("title"), tool.getAttribute("tabindex"), end.querySelectorAll("button").length], ["Add “Alpha”", "Add “Alpha”", "-1", 3]);
  assertEquals(out.acts, [{ type: "row-tool", key: A + "#0" }]);
  // Without one, the heart is first.
  assertEquals(viewRows(LIB).lis[0]!.querySelector('[data-col="actions"] button')!.classList.contains("heart-btn"), true);
});

/* ------------------------------------------------------------ Remove with Delete, Esc, and the marker (#274 S4.3) */

/** The workbench playlist pane's tool: Remove, on Delete, on every line. */
const REMOVE = { icon: "trash", label: "Remove", key: "Delete", lines: true } as const;

Deno.test("trackRow: a tool on Delete says so, in its label and the row's keys; Delete and Backspace give the row's delete, and Esc lets go", () => {
  const out = viewRows(LIB, REMOVE);
  const row = out.lis[0]!.querySelector(".trow")!;
  const tool = row.querySelector('[data-col="actions"] button')!;
  row.focus();
  const pressed = [doc.press("Delete"), doc.press("Backspace"), doc.press("Escape"), doc.press("Delete", { shiftKey: true })];
  assertEquals([tool.getAttribute("aria-label"), row.getAttribute("aria-keyshortcuts")!.endsWith(" Delete Backspace")], ["Remove “Alpha” (Del)", true]);
  assertEquals(pressed.map((e) => e.defaultPrevented), [true, true, true, false]);
  assertEquals(out.acts.filter((a) => a.type !== "row-focus"), [
    { type: "row-key", key: A + "#0", act: { type: "delete" } },
    { type: "row-key", key: A + "#0", act: { type: "delete" } },
    { type: "row-key", key: A + "#0", act: { type: "let-go" } },
  ]);
});

Deno.test("trackRow: without a tool on Delete, Delete is not the row's, and Esc still lets go", () => {
  const { row, acts } = drawn();
  row(0).focus();
  const pressed = [doc.press("Delete"), doc.press("Escape")];
  assertEquals([pressed.map((e) => e.defaultPrevented), row(0).getAttribute("aria-keyshortcuts")!.includes("Delete")], [[false, true], false]);
  assertEquals(acts.filter((a) => a.type !== "row-focus"), [{ type: "row-key", key: A + "#0", act: { type: "let-go" } }]);
});

Deno.test("trackRow: an unavailable line with the list's tool on lines draws the tool, takes the focus, and gives the tool on a click, Delete or Backspace, and lets go on Esc", () => {
  const { row, acts } = line("", REMOVE);
  const tool = row.querySelector('[data-col="actions"] button')!;
  row.focus();
  const pressed = [doc.press("Delete"), doc.press("Backspace"), doc.press("Escape"), doc.press("ArrowDown"), doc.press("Enter")];
  tool.click();
  assertEquals([row.getAttribute("tabindex"), tool.getAttribute("aria-label"), row.getAttribute("aria-keyshortcuts")], ["0", "Remove “Unknown track” (Del)", ROW_KEYS + " Delete Backspace"]);
  assertEquals(pressed.map((e) => e.defaultPrevented), [true, true, true, true, false]);
  const key = "~t9#0";
  assertEquals(acts, [
    { type: "row-focus", key },
    { type: "row-key", key, act: { type: "delete" } },
    { type: "row-key", key, act: { type: "delete" } },
    { type: "row-key", key, act: { type: "let-go" } },
    { type: "row-step", key, by: 1 },
    { type: "row-tool", key },
  ]);
});

Deno.test("trackRow: a tool not on lines leaves an unavailable line as it was: no button, no focus", () => {
  const { row } = line("", { icon: "plus", label: "Add", key: null, lines: false });
  assertEquals([row.getAttribute("tabindex"), row.querySelectorAll("button").length], [null, 0]);
});

Deno.test("trackRow: the insertion marker is the li's class, above or below the row, outside the row's memo", () => {
  const ul = doc.el("ul", { class: "trows" });
  doc.body.append(ul);
  const draw = renderer<RowAct>(ul, doc, () => {});
  const r = inOf(A);
  const c = ctxOf(LIB);
  draw([trackRow(r, c, { at: 1, of: 3, insert: "before" })]);
  const li = ul.querySelector("li")!;
  const row = li.querySelector(".trow")!;
  const before = li.getAttribute("class");
  draw([trackRow(r, c, { at: 1, of: 3, insert: "after" })]);
  const after = li.getAttribute("class");
  draw([trackRow(r, c, { at: 1, of: 3, insert: null })]);
  assertEquals([before, after, li.hasAttribute("class"), ul.querySelector(".trow") === row], ["ins-before", "ins-after", false, true]);
});
